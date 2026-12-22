//! Opt-in frame timing for `scripts/measure.ps1`.
//!
//! Enabled only when `UTTER_PERF_LOG` holds an absolute path. Otherwise each
//! hook costs one check of a lazily initialized static. The log holds only
//! frame timings and content-free prediction metric samples:
//! - `first_frame <unix_ms>`: completion of the first rendered frame.
//! - `f <unix_ms> <micros>`: one rendered frame, from the start of the root
//!   `render` to the end of that update (layout, paint and present included).
use gpui::App;
use std::fs::File;
use std::io::Write;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

struct PerfLog {
    file: File,
    first_written: AtomicBool,
}

static LOG: LazyLock<Option<PerfLog>> = LazyLock::new(|| {
    let path = std::path::PathBuf::from(std::env::var_os("UTTER_PERF_LOG")?);
    if !path.is_absolute() {
        return None;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()?;
    Some(PerfLog {
        file,
        first_written: AtomicBool::new(false),
    })
});

/// One counter increment or histogram observation (milliseconds) per line.
/// Only route/model identifiers, finite outcome labels and ranks are dimensions.
pub fn prediction(
    name: &'static str,
    model: &str,
    value: u64,
    label: Option<&'static str>,
    index: Option<usize>,
) {
    let Some(log) = LOG.as_ref() else { return };
    let mut sample = serde_json::json!({"name":name, "model":model, "value":value});
    let resolution = name == "prediction.resolved";
    if let Some(label) = label {
        sample[if resolution { "result" } else { "outcome" }] = label.into();
    }
    if let Some(index) = index {
        sample[if resolution { "rank" } else { "choices" }] = index.into();
    }
    let line = format!("metric {sample}\n");
    let _ = (&log.file).write_all(line.as_bytes());
}

/// Call at the start of the root view's `render`.
#[inline]
pub fn frame(cx: &mut App) {
    if let Some(log) = LOG.as_ref() {
        track_frame(log, cx);
    }
}

#[cold]
fn track_frame(log: &'static PerfLog, cx: &mut App) {
    let start = Instant::now();
    // Deferred effects run when the update that draws and presents this frame ends.
    cx.defer(move |_| {
        let micros = start.elapsed().as_micros();
        let unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let line = if log.first_written.swap(true, Ordering::Relaxed) {
            format!("f {unix_ms} {micros}\n")
        } else {
            format!("first_frame {unix_ms}\nf {unix_ms} {micros}\n")
        };
        // One unbuffered append per frame: readers never see a torn line and
        // the log stays complete when the process is killed.
        let _ = (&log.file).write_all(line.as_bytes());
    });
}
