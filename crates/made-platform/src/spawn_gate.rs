//! No process is started while this one ends.
//!
//! Windows starts a program in two steps: the process is created with its first
//! thread suspended, and then resumed. A process that ends takes its threads
//! with it wherever they are. One that is between the two steps leaves the new
//! process suspended for good, with every handle it inherited: output pipes,
//! whose readers never see an end, and its working directory, which cannot be
//! removed. So whoever starts programs on a thread that is not waited for holds
//! [`spawning`] while it starts one, and the process ends behind
//! [`no_more_spawns`].
//!
//! This covers a part of it. Only git holds the gate, since it is started all
//! the time: not ssh and ssh-keygen, the Claude listing, the Grok plugin, the
//! probes of terminal programs, the drawing process, the opener and the
//! updater. Of the children of tests only those close it that call
//! `private_home::require`. And Made closes it when its window is closed: a
//! Windows session that ends does not wait for that.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{RwLock, RwLockReadGuard, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

/// Whether programs may be started, and who is starting one.
struct Gate {
    closed: AtomicBool,
    starting: RwLock<()>,
}

static GATE: Gate = Gate::new();

impl Gate {
    const fn new() -> Self {
        Self {
            closed: AtomicBool::new(false),
            starting: RwLock::new(()),
        }
    }

    fn enter(&self) -> Option<Spawning<'_>> {
        let starting = self
            .starting
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Read under the lock: the gate closes before it waits for the lock.
        (!self.closed.load(Ordering::SeqCst)).then_some(Spawning {
            _starting: starting,
        })
    }

    fn close(&self, limit: Duration) -> bool {
        self.closed.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + limit;
        loop {
            match self.starting.try_write() {
                Ok(_) | Err(TryLockError::Poisoned(_)) => return true,
                Err(TryLockError::WouldBlock) if Instant::now() >= deadline => return false,
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(1)),
            }
        }
    }
}

/// A program is being started while this lives.
#[must_use = "the program must be started before this is dropped"]
#[derive(Debug)]
pub struct Spawning<'a> {
    _starting: RwLockReadGuard<'a, ()>,
}

/// Before a program is started: `None` when this process is ending, and none
/// may be started any more.
pub fn spawning() -> Option<Spawning<'static>> {
    GATE.enter()
}

/// The process is about to end: no further program is started, and those being
/// started now are waited for, at most `limit`. Returns whether none is.
pub fn no_more_spawns(limit: Duration) -> bool {
    GATE.close(limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_gate_lets_nothing_start_and_waits_for_what_is_starting() {
        let gate = Gate::new();
        assert!(gate.enter().is_some());
        let (started, starts) = std::sync::mpsc::channel();
        thread::scope(|scope| {
            let held = gate.enter().expect("open");
            let also = gate.enter().expect("several at once");
            let closing = scope.spawn(|| {
                started.send(()).unwrap();
                gate.close(Duration::from_secs(60))
            });
            starts.recv().unwrap();
            let deadline = Instant::now() + Duration::from_secs(60);
            while !gate.closed.load(Ordering::SeqCst) && Instant::now() < deadline {
                thread::yield_now();
            }
            assert!(gate.enter().is_none(), "nothing starts any more");
            drop(held);
            thread::sleep(Duration::from_millis(50));
            assert!(!closing.is_finished(), "one is still starting");
            drop(also);
            assert!(closing.join().unwrap());
        });
        assert!(gate.enter().is_none(), "it stays closed");
    }

    #[test]
    fn the_wait_for_a_program_that_does_not_start_is_bounded() {
        let gate = Gate::new();
        let _held = gate.enter().expect("open");
        let closing = Instant::now();
        assert!(!gate.close(Duration::from_millis(50)));
        assert!(closing.elapsed() >= Duration::from_millis(50));
        assert!(gate.enter().is_none());
    }
}
