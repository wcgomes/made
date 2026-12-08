//! A bounded pool of worker threads that runs the newest job of each owner.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct State {
    running: usize,
    /// The job each owner waits for, oldest first.
    waiting: Vec<(u64, Job)>,
}

/// At most `limit` jobs run at once. An owner has at most one job waiting: a
/// newer one takes its place, so work nobody waits for any more is never done.
/// The newest job runs first. Threads end when nothing waits.
pub(crate) struct Pool {
    name: &'static str,
    limit: usize,
    state: Mutex<State>,
}

impl Pool {
    pub(crate) const fn new(name: &'static str, limit: usize) -> Self {
        Self {
            name,
            limit,
            state: Mutex::new(State {
                running: 0,
                waiting: Vec::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `job` for `owner`, in place of one of its that still waits.
    /// Returns `false` when there is no thread to run it.
    pub(crate) fn submit(
        this: &Arc<Self>,
        owner: u64,
        job: impl FnOnce() + Send + 'static,
    ) -> bool {
        let (replaced, enough) = {
            let mut state = this.lock();
            let replaced = take_waiting(&mut state, owner);
            state.waiting.push((owner, Box::new(job)));
            // A running thread takes it when it is done.
            let enough = state.running >= this.limit;
            if !enough {
                state.running += 1;
            }
            (replaced, enough)
        };
        // Whatever a replaced job holds is dropped without the lock.
        drop(replaced);
        if enough {
            return true;
        }
        let worker = Arc::clone(this);
        let spawned = std::thread::Builder::new()
            .name(this.name.to_owned())
            .spawn(move || worker.work());
        if spawned.is_ok() {
            return true;
        }
        let (abandoned, left) = {
            let mut state = this.lock();
            state.running -= 1;
            let left = state.running > 0;
            let abandoned = if left {
                None
            } else {
                take_waiting(&mut state, owner)
            };
            (abandoned, left)
        };
        drop(abandoned);
        left
    }

    fn work(&self) {
        loop {
            let job = {
                let mut state = self.lock();
                match state.waiting.pop() {
                    Some((_, job)) => job,
                    None => {
                        state.running -= 1;
                        return;
                    }
                }
            };
            // A job that panics loses its result, not the worker.
            drop(catch_unwind(AssertUnwindSafe(job)));
        }
    }

    /// Drops the job of `owner` that still waits.
    pub(crate) fn cancel(&self, owner: u64) {
        let waiting = take_waiting(&mut self.lock(), owner);
        drop(waiting);
    }
}

fn take_waiting(state: &mut State, owner: u64) -> Option<Job> {
    let at = state
        .waiting
        .iter()
        .position(|(waiting, _)| *waiting == owner)?;
    Some(state.waiting.remove(at).1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(20);

    #[test]
    fn at_most_the_limit_runs_at_once_and_every_owner_is_served() {
        let pool = Arc::new(Pool::new("test-pool", 2));
        let running = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let (sender, done) = mpsc::channel();
        for owner in 0..24 {
            let (running, most, sender) = (Arc::clone(&running), Arc::clone(&most), sender.clone());
            assert!(Pool::submit(&pool, owner, move || {
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(now, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(2));
                running.fetch_sub(1, Ordering::SeqCst);
                sender.send(owner).unwrap();
            }));
        }
        let mut served: Vec<u64> = (0..24).map(|_| done.recv_timeout(WAIT).unwrap()).collect();
        served.sort_unstable();
        assert_eq!(served, (0..24).collect::<Vec<_>>());
        assert!(most.load(Ordering::SeqCst) <= 2);
    }

    #[test]
    fn the_newest_job_of_an_owner_replaces_the_one_waiting_and_cancel_drops_it() {
        let pool = Arc::new(Pool::new("test-pool", 1));
        let (release, hold) = mpsc::channel::<()>();
        let (sender, done) = mpsc::channel();
        let (started, running) = mpsc::channel();
        Pool::submit(&pool, 0, move || {
            started.send(()).unwrap();
            hold.recv_timeout(WAIT).unwrap();
        });
        // The only worker must hold job 0 before the others queue, or it
        // could take one of them first.
        running.recv_timeout(WAIT).unwrap();
        for (owner, value) in [(1, "stale"), (2, "closed"), (3, "other"), (1, "newest")] {
            let sender = sender.clone();
            Pool::submit(&pool, owner, move || sender.send(value).unwrap());
        }
        pool.cancel(2);
        drop(sender);
        release.send(()).unwrap();
        let ran: Vec<&str> = std::iter::from_fn(|| done.recv_timeout(WAIT).ok()).collect();
        assert_eq!(ran, ["newest", "other"], "newest first, the rest dropped");
    }

    #[test]
    fn a_job_that_panics_does_not_cost_a_worker() {
        let pool = Arc::new(Pool::new("test-pool", 1));
        let (sender, done) = mpsc::channel();
        Pool::submit(&pool, 0, || panic!("a job failed, on purpose"));
        Pool::submit(&pool, 1, move || sender.send(()).unwrap());
        done.recv_timeout(WAIT).unwrap();
    }
}
