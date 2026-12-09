//! A cheap frame-time recorder for the UI thread, off unless `RAZOR_PROFILE=1`.
//!
//! Each UI frame writes one line to the log (`RAZOR_PROFILE_OUT`, default `Profile.log` in
//! Razor's folder): the frame's UI milliseconds and its slowest spans. On exit a summary with
//! p50, p95 and max per span goes at the end. Nothing is ever drawn in the window.
//!
//! ```ignore
//! let _s = profile::span("timeline");
//! ```
//!
//! With profiling off a span is one relaxed atomic load and no clock read.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

static ON: AtomicBool = AtomicBool::new(false);
static INIT: OnceLock<()> = OnceLock::new();

/// Spans shown per frame line.
const TOP: usize = 5;

fn init() {
    INIT.get_or_init(|| {
        let on = std::env::var("RAZOR_PROFILE").map(|v| !v.trim().is_empty() && v.trim() != "0").unwrap_or(false);
        ON.store(on, Ordering::Relaxed);
    });
}

/// True when `RAZOR_PROFILE` is set.
#[inline]
pub fn enabled() -> bool {
    init();
    ON.load(Ordering::Relaxed)
}

#[derive(Default)]
struct Recorder {
    frame: u64,
    /// This frame's spans, in first-seen order: (name, ms).
    spans: Vec<(&'static str, f32)>,
    dynamic: Vec<(String, f32)>,
    /// Every frame's value per span, for the summary.
    history: HashMap<String, Vec<f32>>,
    frames: Vec<f32>,
    out: Option<std::io::BufWriter<std::fs::File>>,
    path: PathBuf,
}

thread_local! {
    static REC: RefCell<Recorder> = RefCell::new(Recorder::default());
}

/// Times from creation to drop and adds it to this frame's span of the same name.
pub struct Span {
    name: &'static str,
    start: Option<Instant>,
}

impl Drop for Span {
    fn drop(&mut self) {
        if let Some(t) = self.start {
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            REC.with(|r| {
                let mut r = r.borrow_mut();
                match r.spans.iter_mut().find(|s| s.0 == self.name) {
                    Some(s) => s.1 += ms,
                    None => r.spans.push((self.name, ms)),
                }
            });
        }
    }
}

/// Start a span. Cheap and inert when profiling is off.
#[inline]
pub fn span(name: &'static str) -> Span {
    Span { name, start: enabled().then(Instant::now) }
}

/// Run `f` as a span with a name built at run time (a panel title). The name is only built
/// when profiling is on.
pub fn scope<R>(name: impl FnOnce() -> String, f: impl FnOnce() -> R) -> R {
    if !enabled() {
        return f();
    }
    let t = Instant::now();
    let r = f();
    let ms = t.elapsed().as_secs_f32() * 1000.0;
    let name = name();
    REC.with(|rec| {
        let mut rec = rec.borrow_mut();
        match rec.dynamic.iter_mut().find(|s| s.0 == name) {
            Some(s) => s.1 += ms,
            None => rec.dynamic.push((name, ms)),
        }
    });
    r
}

fn log_path() -> PathBuf {
    std::env::var_os("RAZOR_PROFILE_OUT").map(PathBuf::from).unwrap_or_else(|| crate::shell::paths::root().join("Profile.log"))
}

fn open_log(r: &mut Recorder) {
    if r.out.is_none() {
        r.path = log_path();
        if let Some(d) = r.path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        r.out = std::fs::File::create(&r.path).ok().map(std::io::BufWriter::new);
        if let Some(o) = r.out.as_mut() {
            let _ = writeln!(o, "# Razor UI profile: frame, UI ms, slowest spans (ms)");
        }
    }
}

/// Write a `# ` comment line to the log (the UI thread's log; startup time goes here).
pub fn note(line: &str) {
    if !enabled() {
        return;
    }
    REC.with(|r| {
        let mut r = r.borrow_mut();
        open_log(&mut r);
        if let Some(o) = r.out.as_mut() {
            let _ = writeln!(o, "# {line}");
            let _ = o.flush();
        }
    });
}

/// Close the frame: write its line and keep its numbers for the summary.
pub fn end_frame(ui_ms: f32) {
    if !enabled() {
        return;
    }
    REC.with(|r| {
        let mut r = r.borrow_mut();
        r.frame += 1;
        open_log(&mut r);
        let mut all: Vec<(String, f32)> = r.spans.drain(..).map(|(n, ms)| (n.to_string(), ms)).collect();
        all.extend(r.dynamic.drain(..));
        for (n, ms) in &all {
            r.history.entry(n.clone()).or_default().push(*ms);
        }
        r.frames.push(ui_ms);
        all.sort_by(|a, b| b.1.total_cmp(&a.1));
        let top: Vec<String> = all.iter().take(TOP).map(|(n, ms)| format!("{n} {ms:.2}")).collect();
        let line = format!("{} {:.2} | {}", r.frame, ui_ms, top.join(", "));
        if let Some(o) = r.out.as_mut() {
            let _ = writeln!(o, "{line}");
        }
    });
}

/// p50, p95 and max of a list of milliseconds.
pub fn percentiles(v: &[f32]) -> (f32, f32, f32) {
    if v.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let at = |q: f32| s[((s.len() as f32 * q) as usize).min(s.len() - 1)];
    (at(0.5), at(0.95), s[s.len() - 1])
}

/// Write the per-span summary and flush. Call on exit.
pub fn finish() {
    if !enabled() {
        return;
    }
    REC.with(|r| {
        let mut r = r.borrow_mut();
        let frames = r.frames.len();
        let (p50, p95, max) = percentiles(&r.frames);
        let mut rows: Vec<(String, f32, f32, f32, f32)> = r
            .history
            .iter()
            .map(|(n, v)| {
                let (a, b, c) = percentiles(v);
                (n.clone(), v.iter().sum::<f32>(), a, b, c)
            })
            .collect();
        rows.sort_by(|a, b| b.1.total_cmp(&a.1));
        if let Some(o) = r.out.as_mut() {
            let _ = writeln!(o, "\n# Summary over {frames} frames: UI ms p50 {p50:.2}, p95 {p95:.2}, max {max:.2}");
            let _ = writeln!(o, "# span, total ms, p50, p95, max (frames where it ran)");
            for (n, total, a, b, c) in rows {
                let _ = writeln!(o, "{n}: {total:.1} total, p50 {a:.2}, p95 {b:.2}, max {c:.2}");
            }
            let _ = o.flush();
            eprintln!("Razor: profile written to {}", r.path.display());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_of_a_list() {
        let v: Vec<f32> = (1..=100).map(|x| x as f32).collect();
        let (a, b, c) = percentiles(&v);
        assert_eq!(a, 51.0);
        assert_eq!(b, 96.0);
        assert_eq!(c, 100.0);
        assert_eq!(percentiles(&[]), (0.0, 0.0, 0.0));
    }

    #[test]
    fn spans_are_inert_when_off() {
        // RAZOR_PROFILE isn't set under cargo test.
        if !enabled() {
            let s = span("x");
            assert!(s.start.is_none());
        }
    }
}
