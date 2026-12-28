//! Owned shutdown reporting and window-bounds persistence.
//!
//! The GPUI event loop has stopped when these errors are displayed. Nothing in
//! this module opens a dialog from `Drop` or leaves a detached file writer
//! racing a new profile instance.

use crate::app_text::Language;
use crate::storage::WindowBoundsState;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

#[derive(Clone, Copy)]
enum ErrorKind {
    State,
    WindowBounds,
    WindowOpen,
    Fonts,
}

struct Report {
    kind: ErrorKind,
    reason: String,
}

#[derive(Default)]
struct ReportState {
    language: Language,
    errors: Vec<Report>,
    pending_restart: Option<crate::updater::RestartRequest>,
}

#[derive(Clone, Default)]
pub struct ShutdownReporter {
    state: Arc<Mutex<ReportState>>,
}

impl ShutdownReporter {
    pub fn set_language(&self, language: Language) {
        lock(&self.state).language = language;
    }

    pub fn report_state(&self, reason: impl Into<String>) {
        lock(&self.state).errors.push(Report {
            kind: ErrorKind::State,
            reason: reason.into(),
        });
    }

    fn report_window_bounds(&self, reason: impl Into<String>) {
        lock(&self.state).errors.push(Report {
            kind: ErrorKind::WindowBounds,
            reason: reason.into(),
        });
    }

    pub fn report_window_open(&self, reason: String) {
        lock(&self.state).errors.push(Report {
            kind: ErrorKind::WindowOpen,
            reason,
        });
    }

    pub fn report_fonts(&self, reason: impl Into<String>) {
        lock(&self.state).errors.push(Report {
            kind: ErrorKind::Fonts,
            reason: reason.into(),
        });
    }

    /// Schedules an updated binary relaunch for `main` to spawn after GPUI
    /// stops, state flushes complete, and `profile.lock` is released.
    pub fn request_restart(&self, request: crate::updater::RestartRequest) {
        lock(&self.state).pending_restart = Some(request);
    }

    pub fn take_restart(&self) -> Option<crate::updater::RestartRequest> {
        lock(&self.state).pending_restart.take()
    }

    fn take_messages(&self) -> Vec<String> {
        let mut state = lock(&self.state);
        let language = state.language;
        state
            .errors
            .drain(..)
            .map(|error| match error.kind {
                ErrorKind::State => language.shutdown_state_save_failed(&error.reason),
                ErrorKind::WindowBounds => language.window_bounds_save_failed(&error.reason),
                ErrorKind::WindowOpen => language.window_open_failed(&error.reason),
                ErrorKind::Fonts => language.font_registration_failed(&error.reason),
            })
            .collect()
    }

    /// Called by `main` only after GPUI and the bounds worker have stopped.
    pub fn show_and_clear(&self) {
        for message in self.take_messages() {
            rfd::MessageDialog::new()
                .set_title("Utter Harness")
                .set_description(message)
                .set_level(rfd::MessageLevel::Error)
                .show();
        }
    }
}

#[derive(Clone, Copy)]
enum BoundsMessage {
    Save(WindowBoundsState),
    Finish,
}

struct BoundsShared {
    latest: Option<WindowBoundsState>,
    sequence: u64,
    accepting: bool,
    shutdown: bool,
}

impl Default for BoundsShared {
    fn default() -> Self {
        Self {
            latest: None,
            sequence: 0,
            accepting: true,
            shutdown: false,
        }
    }
}

fn begin_update(shared: &mut BoundsShared, state: WindowBoundsState) -> Option<u64> {
    if !shared.accepting || shared.shutdown {
        return None;
    }
    shared.sequence = shared.sequence.wrapping_add(1);
    shared.latest = Some(state);
    Some(shared.sequence)
}

fn current_save(shared: &BoundsShared, sequence: u64) -> Option<WindowBoundsState> {
    (shared.accepting && !shared.shutdown && shared.sequence == sequence)
        .then_some(shared.latest)
        .flatten()
}

fn close_updates(shared: &mut BoundsShared) -> Option<WindowBoundsState> {
    if shared.shutdown {
        return None;
    }
    shared.accepting = false;
    shared.shutdown = true;
    shared.latest.take()
}

struct WriterInner {
    shared: Mutex<BoundsShared>,
    tx: flume::Sender<BoundsMessage>,
    worker: Mutex<Option<JoinHandle<()>>>,
    reporter: ShutdownReporter,
}

/// Cloneable producer side. Clones may remain in debounce tasks during
/// shutdown; the accepting gate makes their late sends harmless no-ops.
#[derive(Clone)]
pub struct WindowBoundsWriter {
    inner: Arc<WriterInner>,
}

impl WindowBoundsWriter {
    pub fn new(reporter: ShutdownReporter) -> Self {
        let (tx, rx) = flume::unbounded::<BoundsMessage>();
        let worker_reporter = reporter.clone();
        let worker = std::thread::Builder::new()
            .name("utter-window-writer".into())
            .spawn(move || {
                while let Ok(message) = rx.recv() {
                    match message {
                        BoundsMessage::Save(state) => {
                            if let Err(error) = crate::storage::save_window_bounds(state) {
                                crate::storage::flag_save_failure();
                                worker_reporter.report_window_bounds(format!("{error:#}"));
                            }
                        }
                        BoundsMessage::Finish => break,
                    }
                }
            })
            .expect("spawn window-bounds writer");
        Self {
            inner: Arc::new(WriterInner {
                shared: Mutex::new(BoundsShared::default()),
                tx,
                worker: Mutex::new(Some(worker)),
                reporter,
            }),
        }
    }

    /// Records the newest observation and returns its debounce generation.
    pub fn begin_update(&self, state: WindowBoundsState) -> Option<u64> {
        begin_update(&mut lock(&self.inner.shared), state)
    }

    /// Sends only if this debounce is still current and shutdown has not
    /// closed the gate. The send is serialized with `shutdown` by the mutex.
    pub fn send_if_current(&self, sequence: u64) {
        let shared = lock(&self.inner.shared);
        let Some(state) = current_save(&shared, sequence) else {
            return;
        };
        if self.inner.tx.send(BoundsMessage::Save(state)).is_err() {
            self.inner
                .reporter
                .report_window_bounds("window writer stopped");
        }
    }

    /// Closes the producer gate, queues the final latest snapshot behind all
    /// earlier sends, then joins the worker before the profile lock is released.
    pub fn shutdown(&self) {
        let latest = close_updates(&mut lock(&self.inner.shared));
        if let Some(state) = latest
            && self.inner.tx.send(BoundsMessage::Save(state)).is_err()
        {
            self.inner
                .reporter
                .report_window_bounds("window writer stopped before the final save");
        }
        if self.inner.tx.send(BoundsMessage::Finish).is_err() {
            self.inner
                .reporter
                .report_window_bounds("window writer stopped before shutdown");
        }
        let worker = lock(&self.inner.worker).take();
        if let Some(worker) = worker
            && worker.join().is_err()
        {
            self.inner
                .reporter
                .report_window_bounds("window writer panicked during shutdown");
        }
    }
}

/// Keeps this import used on all platforms while documenting the debounce
/// unit expected by the GPUI caller.
pub const BOUNDS_DEBOUNCE: Duration = Duration::from_millis(400);

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(x: f32) -> WindowBoundsState {
        WindowBoundsState {
            x,
            y: 0.0,
            width: 1280.0,
            height: 820.0,
            maximized: false,
        }
    }

    #[test]
    fn late_debounces_cannot_overwrite_newer_or_final_bounds() {
        let mut shared = BoundsShared::default();
        let first = begin_update(&mut shared, bounds(1.0)).unwrap();
        let second = begin_update(&mut shared, bounds(2.0)).unwrap();
        assert_eq!(current_save(&shared, first), None);
        assert_eq!(current_save(&shared, second), Some(bounds(2.0)));

        assert_eq!(close_updates(&mut shared), Some(bounds(2.0)));
        assert_eq!(current_save(&shared, second), None);
        assert_eq!(begin_update(&mut shared, bounds(3.0)), None);
        assert_eq!(close_updates(&mut shared), None);
    }

    #[test]
    fn shutdown_reports_errors_in_order_and_drains() {
        let reporter = ShutdownReporter::default();
        reporter.report_state("disk full");
        reporter.report_window_bounds("access denied");
        reporter.report_window_open("display unavailable".into());
        assert_eq!(
            reporter.take_messages(),
            [
                "Could not save changes during shutdown: disk full",
                "Could not save the window position: access denied",
                "Could not open the main window: display unavailable",
            ]
        );
        assert!(reporter.take_messages().is_empty());
    }

    #[test]
    fn shutdown_reporter_stores_and_takes_restart_request() {
        let reporter = ShutdownReporter::default();
        assert_eq!(reporter.take_restart(), None);
        let req =
            crate::updater::RestartRequest::Binary(std::path::PathBuf::from("/tmp/utter-harness"));
        reporter.request_restart(req.clone());
        assert_eq!(reporter.take_restart(), Some(req));
        assert_eq!(reporter.take_restart(), None);
    }
}
