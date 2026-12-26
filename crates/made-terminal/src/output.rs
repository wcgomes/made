//! The bounded queue between the PTY reader and the window.
//!
//! macOS hands out at most 1 KiB of PTY output per read. Output that waits is
//! therefore joined into larger chunks, so that a burst costs one event for
//! every [`READ_CHUNK_MAX`] bytes and not one for every read.

use std::collections::VecDeque;
use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::pty::{PtyEvent, READ_CHUNK_MAX};

#[derive(Default)]
struct State {
    events: VecDeque<PtyEvent>,
    /// The other end is gone.
    ended: bool,
}

struct Shared {
    state: Mutex<State>,
    /// An event came, or one was taken from a full queue, or an end is gone.
    changed: Condvar,
    capacity: usize,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end(&self) {
        self.lock().ended = true;
        self.changed.notify_all();
    }
}

/// The receiver is gone.
#[derive(Debug)]
pub(crate) struct Closed;

pub(crate) struct OutputSender(Arc<Shared>);
pub(crate) struct OutputReceiver(Arc<Shared>);

/// A queue of at most `capacity` events.
pub(crate) fn output_queue(capacity: usize) -> (OutputSender, OutputReceiver) {
    let shared = Arc::new(Shared {
        state: Mutex::default(),
        changed: Condvar::new(),
        capacity: capacity.max(1),
    });
    (OutputSender(Arc::clone(&shared)), OutputReceiver(shared))
}

impl OutputSender {
    /// Queue output, waiting while the queue is full. Returns whether it
    /// joined a chunk that was waiting, and so is no event of its own.
    pub(crate) fn send_data(&self, data: &[u8]) -> Result<bool, Closed> {
        let mut state = self.0.lock();
        if state.ended {
            return Err(Closed);
        }
        if let Some(PtyEvent::Data(last)) = state.events.back_mut() {
            if last.len() + data.len() <= READ_CHUNK_MAX {
                last.extend_from_slice(data);
                return Ok(true);
            }
        }
        self.queue(state, PtyEvent::Data(data.to_vec()))?;
        Ok(false)
    }

    /// Queue an event, waiting while the queue is full.
    pub(crate) fn send(&self, event: PtyEvent) -> Result<(), Closed> {
        self.queue(self.0.lock(), event)
    }

    fn queue(&self, state: MutexGuard<'_, State>, event: PtyEvent) -> Result<(), Closed> {
        let mut state = self
            .0
            .changed
            .wait_while(state, |state| {
                !state.ended && state.events.len() >= self.0.capacity
            })
            .unwrap_or_else(PoisonError::into_inner);
        if state.ended {
            return Err(Closed);
        }
        state.events.push_back(event);
        drop(state);
        self.0.changed.notify_all();
        Ok(())
    }
}

impl Drop for OutputSender {
    fn drop(&mut self) {
        self.0.end();
    }
}

impl OutputReceiver {
    pub(crate) fn try_recv(&self) -> Result<PtyEvent, TryRecvError> {
        self.take(&mut self.0.lock())
    }

    pub(crate) fn recv_timeout(&self, timeout: Duration) -> Result<PtyEvent, RecvTimeoutError> {
        let deadline = Instant::now() + timeout;
        let mut state = self.0.lock();
        loop {
            match self.take(&mut state) {
                Ok(event) => return Ok(event),
                Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
                Err(TryRecvError::Empty) => {}
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(RecvTimeoutError::Timeout);
            }
            state = self
                .0
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn take(&self, state: &mut State) -> Result<PtyEvent, TryRecvError> {
        let full = state.events.len() >= self.0.capacity;
        match state.events.pop_front() {
            Some(event) => {
                if full {
                    self.0.changed.notify_all();
                }
                Ok(event)
            }
            None if state.ended => Err(TryRecvError::Disconnected),
            None => Err(TryRecvError::Empty),
        }
    }
}

impl Drop for OutputReceiver {
    fn drop(&mut self) {
        self.0.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(event: PtyEvent) -> Vec<u8> {
        match event {
            PtyEvent::Data(data) => data,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn waiting_output_is_joined_up_to_a_chunk_and_keeps_its_order() {
        let (sender, receiver) = output_queue(2);
        assert!(!sender.send_data(&[1; 1024]).unwrap());
        assert!(sender.send_data(&[2; 1024]).unwrap());
        assert!(!sender.send_data(&[3; READ_CHUNK_MAX]).unwrap());
        let first = data(receiver.try_recv().unwrap());
        assert_eq!(first, [[1; 1024], [2; 1024]].concat());
        sender.send(PtyEvent::Eof).unwrap();
        assert_eq!(data(receiver.try_recv().unwrap()), [3; READ_CHUNK_MAX]);
        assert!(matches!(receiver.try_recv(), Ok(PtyEvent::Eof)));
        assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)));
        drop(sender);
        let ended = receiver.recv_timeout(Duration::from_secs(5));
        assert!(matches!(ended, Err(RecvTimeoutError::Disconnected)));
    }

    #[test]
    fn a_full_queue_holds_the_reader_until_there_is_room_or_nobody_left() {
        let (sender, receiver) = output_queue(1);
        sender.send_data(&[0; READ_CHUNK_MAX]).unwrap();
        let reader = std::thread::spawn(move || {
            let second = sender.send_data(&[1]);
            (
                second.is_ok(),
                sender.send_data(&[2; READ_CHUNK_MAX]).is_err(),
            )
        });
        std::thread::sleep(Duration::from_millis(50));
        assert!(!reader.is_finished());
        receiver.try_recv().unwrap();
        while receiver.0.lock().events.is_empty() {
            std::thread::yield_now();
        }
        drop(receiver);
        assert_eq!(reader.join().unwrap(), (true, true));
    }
}
