//! The callback worker threads call after queueing a result.

use std::sync::{Arc, Mutex};

/// Callback the worker threads call right after they queue a result, so the
/// consumer can sleep until there is something to poll. It must be cheap and
/// must not block; it is never called while a lock is held.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// A callback that can be set after the threads that call it were started.
#[derive(Clone, Default)]
pub(crate) struct WakeSlot(Arc<Mutex<Option<Wake>>>);

impl WakeSlot {
    pub(crate) fn set(&self, wake: Wake) {
        *self.0.lock().unwrap_or_else(|err| err.into_inner()) = Some(wake);
    }

    /// Calls the callback, if any, with the slot's lock released.
    pub(crate) fn call(&self) {
        let wake = self.0.lock().unwrap_or_else(|err| err.into_inner()).clone();
        if let Some(wake) = wake {
            wake();
        }
    }
}
