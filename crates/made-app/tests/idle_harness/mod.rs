//! Run an [`AppHarness`] the way eframe does: a frame runs only when the app
//! asked for one, at the deadline it asked for, in real time.
//!
//! The scheduler is egui's repaint callback, which sees every request that
//! moves the next frame sooner: from inside a pass (`request_repaint_after`
//! while painting) and from worker threads (`Context::request_repaint`).
//! Between frames the harness sleeps, so worker results reach the app only
//! when a worker woke the window, as in the real event loop.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use made_app::{ExplorerPane, Workbench};

use crate::app_harness::AppHarness;

/// What happened during [`AppHarness::run_idle`].
#[derive(Debug, Default)]
pub struct IdleReport {
    /// Frames the app ran.
    pub frames: u64,
    /// When each frame ran, from the start of the run.
    pub frame_times: Vec<Duration>,
    /// Whether a frame was still requested when the run ended.
    pub repaint_requested: bool,
    /// Why each frame ran (egui repaint causes, `file:line` of the request).
    pub reasons: Vec<String>,
}

impl IdleReport {
    /// One-line summary for assertion messages.
    pub fn summary(&self) -> String {
        let mut reasons = self.reasons.clone();
        reasons.sort();
        reasons.dedup();
        format!(
            "frames={} pending={} times={:?} reasons={:?}",
            self.frames,
            self.repaint_requested,
            self.frame_times
                .iter()
                .map(|time| time.as_millis())
                .collect::<Vec<_>>(),
            reasons
        )
    }
}

/// The deadline of the next frame the app asked for.
#[derive(Clone, Default)]
pub struct RepaintSchedule {
    next: Arc<Mutex<Option<Instant>>>,
}

impl RepaintSchedule {
    /// Install the schedule as `ctx`'s repaint callback.
    pub fn install(ctx: &egui::Context) -> Self {
        let schedule = Self::default();
        let next = Arc::clone(&schedule.next);
        ctx.set_request_repaint_callback(move |info| {
            if info.viewport_id != egui::ViewportId::ROOT {
                return;
            }
            let at = Instant::now() + info.delay.min(Duration::from_secs(3600));
            let mut next = next.lock().unwrap();
            if next.is_none_or(|current| at < current) {
                *next = Some(at);
            }
        });
        schedule
    }

    /// The pending deadline, if any.
    pub fn next(&self) -> Option<Instant> {
        *self.next.lock().unwrap()
    }

    fn take_due(&self, now: Instant) -> bool {
        let mut next = self.next.lock().unwrap();
        if next.is_some_and(|at| at <= now) {
            *next = None;
            true
        } else {
            false
        }
    }
}

/// An app driven only by its own repaint requests.
pub struct IdleApp {
    pub app: AppHarness,
    schedule: RepaintSchedule,
    clock: Instant,
    /// Causes of the frames run since the last [`Self::run_idle`] took them,
    /// input frames included: a request made before an input frame began is
    /// reported by that frame, which `run_idle` does not run.
    causes: Vec<String>,
}

impl IdleApp {
    /// Install the repaint schedule and run one frame so the app can state
    /// what it wants next.
    pub fn new(app: AppHarness) -> Self {
        let schedule = RepaintSchedule::install(&app.ctx);
        let mut idle = Self {
            app,
            schedule,
            clock: Instant::now(),
            causes: Vec::new(),
        };
        idle.frame(Vec::new());
        idle
    }

    /// Run frames only when the app asks for them, for `duration` of real
    /// time, with egui time following the real clock.
    pub fn run_idle(&mut self, duration: Duration) -> IdleReport {
        let start = Instant::now();
        let end = start + duration;
        let mut report = IdleReport {
            reasons: std::mem::take(&mut self.causes),
            ..IdleReport::default()
        };
        loop {
            let now = Instant::now();
            if now >= end {
                break;
            }
            if self.schedule.take_due(now) {
                self.frame(Vec::new());
                report.frames += 1;
                report.frame_times.push(now.duration_since(start));
                report.reasons.append(&mut self.causes);
                continue;
            }
            let wait = self
                .schedule
                .next()
                .map_or(end, |at| at.min(end))
                .saturating_duration_since(now)
                .min(Duration::from_millis(5));
            std::thread::sleep(wait);
        }
        report.repaint_requested = self.schedule.next().is_some_and(|at| at <= end);
        report
    }

    /// Run until the app has gone `quiet` without asking for a frame and no
    /// startup work is still outstanding, for at most `max`: startup work
    /// (tree load, watcher install, git status) delivers at its own pace, and
    /// the spec's idle starts once nothing is pending. A watcher install can
    /// outlast `quiet` (the platform watcher takes over a second to start
    /// under load), and its delivery is a real wake, not idle noise. Returns
    /// whether the app became idle.
    pub fn settle(&mut self, quiet: Duration, max: Duration) -> bool {
        let deadline = Instant::now() + max;
        while Instant::now() < deadline {
            if self.run_idle(quiet).frames == 0 && !self.startup_pending() {
                return true;
            }
        }
        false
    }

    /// Whether an explorer is still installing its watcher.
    pub fn startup_pending(&self) -> bool {
        self.app.model.workspace_ids().any(|id| {
            self.app
                .model
                .workspace(id)
                .and_then(Workbench::explorer)
                .is_some_and(ExplorerPane::watcher_loading)
        })
    }

    /// Run one frame now with `events`, as user input would.
    pub fn input(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.frame(events)
    }

    /// One eframe frame: `logic` and `ui` inside the same egui pass, as
    /// `eframe::native::epi_integration::EpiIntegration::update` runs them, so
    /// repaint requests made by `logic` count for this pass.
    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        let now = Instant::now();
        self.app.time += now.duration_since(self.clock).as_secs_f64();
        self.clock = now;
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(self.app.width, self.app.height),
            )),
            time: Some(self.app.time),
            events,
            ..Default::default()
        };
        if let Some(focused) = self.app.window_focused {
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .focused = Some(focused);
        }
        let model = &mut self.app.model;
        let mut output = self.app.ctx.run_ui(raw, |ui| {
            model.logic(ui.ctx());
            model.ui(ui);
        });
        output.textures_delta.clear();
        self.causes.extend(
            self.app
                .ctx
                .repaint_causes()
                .iter()
                .map(ToString::to_string),
        );
        output
    }
}
