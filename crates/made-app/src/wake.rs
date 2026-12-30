//! Waking the window from other threads.
//!
//! The window runs a frame only when something asked for one. A worker that
//! delivers a result the UI polls with `try_recv` calls [`AppWake::wake`]
//! right after the send, so an idle window shows the result at once instead
//! of finding it on a later poll.
//!
//! A handle is made before the window's context exists (workbenches and
//! workers are built off the UI thread) and is bound to the context by the
//! first pass that sees it. A wake before that is dropped: the binding pass
//! polls every source anyway.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui;

/// How long hidden-tab output may wait for the frame that drains it, and the
/// time between the frames it makes. RE-03 asks for at most 40 frames in ten
/// seconds on top of the window's other work, which 250 ms leaves no room for.
pub const HIDDEN_COALESCE: Duration = Duration::from_millis(300);

/// The shortest delay a wake asks egui for. A zero delay makes egui run two
/// passes (it repeats an immediate request once "to let things settle"); one
/// millisecond runs one.
pub const MIN_WAKE_DELAY: Duration = Duration::from_millis(1);

/// A plain wake callback, as the domain crates take it.
pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Shared {
    ctx: OnceLock<egui::Context>,
    /// Nanoseconds from `epoch` at which the last frame began; 0 before any.
    last_frame: AtomicU64,
    /// Nanoseconds from `epoch` of the frame a paced wake already asked egui
    /// for, until a frame begins; 0 when none is asked for. Further paced
    /// wakes before that deadline leave egui alone: each call that moves
    /// egui's deadline sooner costs the event loop one event.
    armed_until: AtomicU64,
    epoch: OnceLock<Instant>,
}

thread_local! {
    /// The handle of the window the UI thread is running a frame for.
    static AMBIENT: RefCell<Option<AppWake>> = const { RefCell::new(None) };
}

/// The handle of the window the calling thread is running a frame for, or a
/// handle that reaches no window when it runs none (a worker, a test that
/// does not drive frames). Worker threads that start while the UI builds a
/// frame take it, so they can wake that window when their result is ready.
pub fn ambient() -> AppWake {
    AMBIENT.with(|slot| slot.borrow().clone().unwrap_or_default())
}

/// Restores the previous ambient handle when dropped.
pub struct AmbientGuard {
    previous: Option<AppWake>,
}

impl Drop for AmbientGuard {
    fn drop(&mut self) {
        AMBIENT.with(|slot| *slot.borrow_mut() = self.previous.take());
    }
}

/// A handle that makes the window run a frame. Cheap to clone; every clone
/// wakes the same window.
#[derive(Clone, Default)]
pub struct AppWake {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for AppWake {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AppWake")
            .field("bound", &self.is_bound())
            .finish()
    }
}

impl AppWake {
    /// A handle bound to no window yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind the handle to the window's context. The first call wins.
    pub fn bind(&self, ctx: &egui::Context) {
        let _ = self.shared.ctx.set(ctx.clone());
    }

    /// A bound handle for tests, with the number of frames asked for.
    #[cfg(test)]
    pub(crate) fn counting() -> (Self, Arc<std::sync::atomic::AtomicUsize>) {
        let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        let ctx = egui::Context::default();
        ctx.set_request_repaint_callback(move |_| {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let wake = Self::new();
        wake.bind(&ctx);
        (wake, wakes)
    }

    /// Make this handle the ambient one of the calling thread until the guard
    /// drops. Nested frames (a workbench inside the app) keep the outer one.
    pub fn enter(&self) -> AmbientGuard {
        AMBIENT.with(|slot| {
            let mut slot = slot.borrow_mut();
            let previous = slot.take();
            *slot = Some(
                previous
                    .clone()
                    .filter(AppWake::is_bound)
                    .unwrap_or_else(|| self.clone()),
            );
            AmbientGuard { previous }
        })
    }

    /// Whether the handle reaches a window.
    pub fn is_bound(&self) -> bool {
        self.shared.ctx.get().is_some()
    }

    /// The window's context, once bound.
    pub fn context(&self) -> Option<&egui::Context> {
        self.shared.ctx.get()
    }

    /// Record that a frame began now, for [`Self::wake_paced`]. Call it in
    /// every frame before polling what paced wakes announce: it ends the
    /// pacing window, so a wake after it asks egui for the next frame.
    pub fn frame_started(&self) {
        let epoch = *self.shared.epoch.get_or_init(Instant::now);
        let nanos = u64::try_from(epoch.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.shared
            .last_frame
            .store(nanos.max(1), Ordering::Relaxed);
        // A read-modify-write, paired with the one in `wake_paced`: a wake
        // that saw the window still armed released its send to this frame,
        // whose polls come after this line.
        self.shared.armed_until.swap(0, Ordering::AcqRel);
    }

    /// Run a frame as soon as possible.
    pub fn wake(&self) {
        self.wake_after(MIN_WAKE_DELAY);
    }

    /// Run a frame in at most `delay` (at least [`MIN_WAKE_DELAY`]). Several
    /// requests keep the earliest.
    pub fn wake_after(&self, delay: Duration) {
        if let Some(ctx) = self.shared.ctx.get() {
            ctx.request_repaint_after(delay.max(MIN_WAKE_DELAY));
        }
    }

    /// Run a frame as soon as possible, but no sooner than `interval` after
    /// the last one began or was due: output that keeps arriving paces the
    /// frames instead of running one per chunk. Only the first wake of a
    /// pacing window asks egui for the frame; the others find it armed.
    pub fn wake_paced(&self, interval: Duration) {
        let Some(epoch) = self.shared.epoch.get() else {
            self.wake();
            return;
        };
        let nanos = |duration: Duration| u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        let now = nanos(epoch.elapsed());
        let soonest = now.saturating_add(nanos(MIN_WAKE_DELAY));
        let last_frame = self.shared.last_frame.load(Ordering::Relaxed);
        let mut target = None;
        // Always a write, also when the window is already armed: see
        // `frame_started`.
        let _ = self
            .shared
            .armed_until
            .try_update(Ordering::AcqRel, Ordering::Acquire, |armed| {
                if armed != 0 && now < armed {
                    target = None;
                    return Some(armed);
                }
                // A due deadline whose frame has not begun yet (it is
                // starting, or late) paces the next one; otherwise the last
                // frame does.
                let base = if armed != 0 { armed } else { last_frame };
                let next = base.saturating_add(nanos(interval)).max(soonest);
                target = Some(next);
                Some(next)
            });
        if let Some(target) = target {
            self.wake_after(Duration::from_nanos(target.saturating_sub(now)));
        }
    }

    /// The handle as a plain callback for a domain crate's worker.
    pub fn callback(&self) -> WakeFn {
        let wake = self.clone();
        Arc::new(move || wake.wake())
    }

    /// A callback for the output of a terminal: immediate (paced to the
    /// active frame interval) while `visible` says its tab is shown, and
    /// coalesced into one frame per [`HIDDEN_COALESCE`] otherwise.
    pub fn terminal_callback(&self, visible: Arc<AtomicBool>) -> WakeFn {
        let wake = self.clone();
        Arc::new(move || {
            if visible.load(Ordering::Relaxed) {
                wake.wake_paced(crate::metrics::ACTIVE_REPAINT_INTERVAL);
            } else {
                wake.wake_after(HIDDEN_COALESCE);
            }
        })
    }
}

/// A channel sender that wakes the window after every value it delivers.
pub struct WakingSender<T> {
    inner: std::sync::mpsc::Sender<T>,
    wake: AppWake,
}

impl<T> Clone for WakingSender<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            wake: self.wake.clone(),
        }
    }
}

impl<T> WakingSender<T> {
    /// A channel whose sender wakes the window through `wake`.
    pub fn channel(wake: AppWake) -> (Self, std::sync::mpsc::Receiver<T>) {
        let (inner, receiver) = std::sync::mpsc::channel();
        (Self { inner, wake }, receiver)
    }

    /// Send `value`, then wake the window.
    pub fn send(&self, value: T) -> Result<(), std::sync::mpsc::SendError<T>> {
        self.inner.send(value)?;
        self.wake.wake();
        Ok(())
    }
}

/// [`WakingSender`] over a bounded channel.
pub struct WakingSyncSender<T> {
    inner: std::sync::mpsc::SyncSender<T>,
    wake: AppWake,
}

impl<T> Clone for WakingSyncSender<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            wake: self.wake.clone(),
        }
    }
}

impl<T> WakingSyncSender<T> {
    /// A bounded channel whose sender wakes the window through `wake`.
    pub fn channel(bound: usize, wake: AppWake) -> (Self, std::sync::mpsc::Receiver<T>) {
        let (inner, receiver) = std::sync::mpsc::sync_channel(bound);
        (Self { inner, wake }, receiver)
    }

    /// Send `value`, waiting for room, then wake the window.
    pub fn send(&self, value: T) -> Result<(), std::sync::mpsc::SendError<T>> {
        self.inner.send(value)?;
        self.wake.wake();
        Ok(())
    }

    /// Send `value` if there is room, then wake the window.
    pub fn try_send(&self, value: T) -> Result<(), std::sync::mpsc::TrySendError<T>> {
        self.inner.try_send(value)?;
        self.wake.wake();
        Ok(())
    }
}

impl<T> std::fmt::Debug for WakingSender<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WakingSender")
            .finish_non_exhaustive()
    }
}

impl<T> std::fmt::Debug for WakingSyncSender<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WakingSyncSender")
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A bound handle whose context records every call egui makes to the
    /// event loop, and runs passes on demand.
    fn rig() -> (AppWake, egui::Context, Arc<Mutex<Vec<Duration>>>) {
        let ctx = egui::Context::default();
        let calls: Arc<Mutex<Vec<Duration>>> = Arc::default();
        let seen = Arc::clone(&calls);
        ctx.set_request_repaint_callback(move |info| seen.lock().unwrap().push(info.delay));
        let wake = AppWake::new();
        wake.bind(&ctx);
        // egui's first passes ask for more passes of their own.
        for _ in 0..10 {
            if !ctx.has_requested_repaint() {
                break;
            }
            pass(&ctx, &wake);
        }
        assert!(!ctx.has_requested_repaint(), "the rig never went quiet");
        (wake, ctx, calls)
    }

    /// One pass whose logic records the frame start, as the app does.
    fn pass(ctx: &egui::Context, wake: &AppWake) {
        ctx.run_ui(egui::RawInput::default(), |_| wake.frame_started())
            .textures_delta
            .clear();
    }

    #[test]
    fn a_stream_of_paced_wakes_reaches_egui_once_per_window() {
        let (wake, ctx, calls) = rig();
        pass(&ctx, &wake);
        calls.lock().unwrap().clear();
        let interval = Duration::from_millis(14);
        let start = Instant::now();
        // Output chunks arriving far faster than frames.
        while start.elapsed() < Duration::from_millis(5) {
            wake.wake_paced(interval);
        }
        let first = calls.lock().unwrap().clone();
        assert_eq!(first.len(), 1, "one event for the window: {first:?}");
        assert!(first[0] >= MIN_WAKE_DELAY, "never a zero delay: {first:?}");
        assert!(first[0] <= interval, "{first:?}");

        // The frame runs and the next window starts.
        pass(&ctx, &wake);
        calls.lock().unwrap().clear();
        for _ in 0..1000 {
            wake.wake_paced(interval);
        }
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_due_window_paces_the_next_frame_from_its_deadline() {
        let (wake, ctx, calls) = rig();
        pass(&ctx, &wake);
        let interval = Duration::from_millis(14);
        wake.wake_paced(interval);
        // The frame is due but has not begun (it is starting, or late): the
        // next wake asks for the frame after it, never for an immediate one.
        std::thread::sleep(interval + Duration::from_millis(2));
        calls.lock().unwrap().clear();
        wake.wake_paced(interval);
        let late = calls.lock().unwrap().clone();
        assert!(
            late.iter().all(|delay| *delay >= MIN_WAKE_DELAY),
            "no zero delay: {late:?}"
        );
    }

    #[test]
    fn an_immediate_wake_runs_one_pass() {
        let (wake, ctx, calls) = rig();
        pass(&ctx, &wake);
        calls.lock().unwrap().clear();
        wake.wake();
        wake.wake();
        let woke = calls.lock().unwrap().clone();
        assert_eq!(woke, vec![MIN_WAKE_DELAY], "one event, nonzero delay");
        // The pass it causes asks for no other one.
        calls.lock().unwrap().clear();
        pass(&ctx, &wake);
        assert!(!ctx.has_requested_repaint(), "a second pass would follow");
        assert!(calls.lock().unwrap().is_empty());
    }
}
