//! Startup time: from process start to the first painted frame, with the slow steps on the way.
//! Logged only under `RAZOR_PROFILE=1` (to stderr and the profile log).
//!
//! "Painted" is the start of the second UI frame: eframe presents frame 1 before it runs frame
//! 2, and the first frame asks for a second one right away.

use parking_lot::Mutex;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

struct Clock {
    /// When `main` started.
    main: Instant,
    /// How old the process already was at that point (DLL loading, the runtime).
    before_main: Option<Duration>,
}

static CLOCK: OnceLock<Clock> = OnceLock::new();
static STEPS: Mutex<Vec<(&'static str, Duration)>> = Mutex::new(Vec::new());
static FRAMES: Mutex<u32> = Mutex::new(0);

/// Call first thing in `main`.
pub fn mark_main() {
    CLOCK.get_or_init(|| Clock { main: Instant::now(), before_main: super::process_age() });
}

/// Time since the process started (since `main` when the OS can't say).
pub fn since_start() -> Duration {
    let c = CLOCK.get_or_init(|| Clock { main: Instant::now(), before_main: None });
    c.main.elapsed() + c.before_main.unwrap_or_default()
}

/// Time a startup step (only recorded with profiling on).
pub fn step<R>(name: &'static str, f: impl FnOnce() -> R) -> R {
    if !crate::profile::enabled() {
        return f();
    }
    let t = Instant::now();
    let r = f();
    STEPS.lock().push((name, t.elapsed()));
    r
}

/// Laps through a run of startup steps: `lap("fonts")` records the time since the last lap.
pub struct Laps(Option<Instant>);

pub fn laps() -> Laps {
    Laps(crate::profile::enabled().then(Instant::now))
}

impl Laps {
    pub fn lap(&mut self, name: &'static str) {
        if let Some(t) = self.0.as_mut() {
            STEPS.lock().push((name, t.elapsed()));
            *t = Instant::now();
        }
    }
}

/// Record a step measured elsewhere.
pub fn record(name: &'static str, d: Duration) {
    if crate::profile::enabled() {
        STEPS.lock().push((name, d));
    }
}

/// The steps over `min`, slowest first, as "name 12.3" (ms).
pub fn report(steps: &[(&'static str, Duration)], min: Duration) -> String {
    let mut s: Vec<_> = steps.iter().filter(|s| s.1 >= min).collect();
    s.sort_by(|a, b| b.1.cmp(&a.1));
    s.iter().map(|(n, d)| format!("{n} {:.1}", d.as_secs_f64() * 1000.0)).collect::<Vec<_>>().join(", ")
}

/// Call at the start of every UI frame. On the second frame (the first one is on screen by
/// then) it logs the startup time once.
pub fn ui_frame(ctx: &eframe::egui::Context) {
    let mut n = FRAMES.lock();
    *n += 1;
    match *n {
        1 => {
            // Make sure there is a second frame to measure against.
            ctx.request_repaint();
            if crate::profile::enabled() {
                STEPS.lock().push(("(first UI frame starts)", since_start()));
            }
        }
        2 if crate::profile::enabled() => {
            let total = since_start();
            let c = CLOCK.get();
            let pre = c.and_then(|c| c.before_main).map(|d| format!("{:.0} ms before main, ", d.as_secs_f64() * 1000.0)).unwrap_or_default();
            let steps = STEPS.lock().clone();
            let line = format!(
                "startup: first frame painted {:.0} ms after process start ({pre}steps over 5 ms: {})",
                total.as_secs_f64() * 1000.0,
                report(&steps, Duration::from_millis(5))
            );
            eprintln!("Razor: {line}");
            crate::profile::note(&line);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_lists_slow_steps_first() {
        let s = [("fonts", Duration::from_millis(40)), ("tiny", Duration::from_micros(100)), ("gpu", Duration::from_millis(120))];
        assert_eq!(report(&s, Duration::from_millis(5)), "gpu 120.0, fonts 40.0");
    }

    #[test]
    fn the_process_is_older_than_zero() {
        mark_main();
        assert!(since_start() > Duration::ZERO);
    }
}
