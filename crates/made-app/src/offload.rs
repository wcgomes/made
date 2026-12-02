//! Dropping a value on a thread of its own.
//!
//! Stopping a platform file watcher is not quick: macOS purges the event
//! history of the watched device when an FSEvents stream stops, which took
//! 250 ms or more on a quiet machine and seconds under load. A frame that
//! drops the watcher of the old explorer root (a root switch) or of a closed
//! file would stall the window for that long. [`Offloaded`] hands the value
//! to a thread that does nothing else, so the frame goes on.
//!
//! The thread sleeps on its queue; it never wakes on a period.

use std::ops::{Deref, DerefMut};
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::thread;

type Junk = Box<dyn Send>;

fn sender() -> Option<&'static Sender<Junk>> {
    static SENDER: OnceLock<Option<Sender<Junk>>> = OnceLock::new();
    SENDER
        .get_or_init(|| {
            let (sender, receiver) = mpsc::channel::<Junk>();
            thread::Builder::new()
                .name("made-offload-drop".to_owned())
                .spawn(move || {
                    while let Ok(junk) = receiver.recv() {
                        drop(junk);
                    }
                })
                .ok()
                .map(|_| sender)
        })
        .as_ref()
}

/// Drop `value` on the offload thread; on the calling thread when there is
/// none.
pub fn discard<T: Send + 'static>(value: T) {
    match sender() {
        Some(sender) => {
            // A closed queue hands the value back: dropping it here is the
            // fallback.
            let _ = sender.send(Box::new(value));
        }
        None => drop(value),
    }
}

/// A value that is dropped by [`discard`].
pub struct Offloaded<T: Send + 'static>(Option<T>);

impl<T: Send + 'static> Offloaded<T> {
    pub fn new(value: T) -> Self {
        Self(Some(value))
    }
}

impl<T: Send + 'static> Deref for Offloaded<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.0
            .as_ref()
            .expect("an offloaded value is present until drop")
    }
}

impl<T: Send + 'static> DerefMut for Offloaded<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0
            .as_mut()
            .expect("an offloaded value is present until drop")
    }
}

impl<T: Send + 'static> Drop for Offloaded<T> {
    fn drop(&mut self) {
        if let Some(value) = self.0.take() {
            discard(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    struct DropsOn(mpsc::Sender<String>);

    impl Drop for DropsOn {
        fn drop(&mut self) {
            let name = thread::current().name().map(str::to_owned);
            let _ = self.0.send(name.unwrap_or_default());
        }
    }

    #[test]
    fn an_offloaded_value_drops_on_the_offload_thread() {
        let (sender, receiver) = mpsc::channel();
        drop(Offloaded::new(DropsOn(sender)));
        // Other drops may be ahead of it in the queue, each as slow as a
        // watcher stopping on a loaded machine.
        assert_eq!(
            receiver.recv_timeout(Duration::from_secs(120)).unwrap(),
            "made-offload-drop"
        );
    }

    #[test]
    fn an_offloaded_value_reads_and_writes_through() {
        let mut value = Offloaded::new(vec![1]);
        value.push(2);
        assert_eq!(value.len(), 2);
    }
}
