//! JSON-lines events on stdout (`razor_core::helper::HelperEvent`), human notes on stderr.
//!
//! Write failures are ignored on purpose: when the SSH session that started a long export
//! drops, the export keeps going and its output stays on the helper.

use crate::error::CliError;
use razor_core::helper::HelperEvent;
use std::io::Write;
use std::time::{Duration, Instant};

pub struct Progress<W: Write> {
    out: W,
    started: Instant,
    stage: String,
    stage_started: Instant,
    last_progress: Option<Instant>,
    /// Progress events closer together than this are dropped (except the last one).
    pub min_interval: Duration,
    /// Also echo a short line per event to stderr.
    pub echo: bool,
}

impl Progress<std::io::Stdout> {
    pub fn stdout() -> Self {
        Progress::new(std::io::stdout())
    }
}

impl<W: Write> Progress<W> {
    pub fn new(out: W) -> Self {
        let now = Instant::now();
        Progress {
            out,
            started: now,
            stage: String::new(),
            stage_started: now,
            last_progress: None,
            min_interval: Duration::from_millis(250),
            echo: false,
        }
    }

    pub fn into_inner(self) -> W {
        self.out
    }

    pub fn elapsed_s(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn emit(&mut self, ev: &HelperEvent) {
        if self.echo {
            eprintln!("{}", human(ev));
        }
        if serde_json::to_writer(&mut self.out, ev).is_ok() {
            let _ = self.out.write_all(b"\n");
            let _ = self.out.flush();
        }
    }

    pub fn start(&mut self, command: &str, detail: serde_json::Value) {
        self.emit(&HelperEvent::Start { command: command.into(), version: env!("CARGO_PKG_VERSION").into(), detail });
    }

    pub fn warn(&mut self, message: impl Into<String>) {
        self.emit(&HelperEvent::Warn { message: message.into() });
    }

    /// `done` of `total` units finished in `stage`. Throttled; the final unit always goes out.
    pub fn progress(&mut self, stage: &str, done: u64, total: u64) {
        let now = Instant::now();
        if stage != self.stage {
            self.stage = stage.to_string();
            self.stage_started = now;
            self.last_progress = None;
        }
        let last = done >= total;
        if !last {
            if let Some(t) = self.last_progress {
                if now.duration_since(t) < self.min_interval {
                    return;
                }
            }
        }
        self.last_progress = Some(now);
        let secs = now.duration_since(self.stage_started).as_secs_f64();
        let (fps, eta_s) = rates(done, total, secs);
        self.emit(&HelperEvent::Progress { stage: stage.into(), done, total, fps, eta_s });
    }

    pub fn done(&mut self, output: Option<String>, detail: serde_json::Value) {
        let elapsed_s = round3(self.elapsed_s());
        self.emit(&HelperEvent::Done { elapsed_s, output, detail });
    }

    pub fn error(&mut self, e: &CliError) {
        self.emit(&HelperEvent::Error { kind: e.kind().into(), message: e.to_string() });
    }
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// Units per second so far and seconds left at that pace.
pub fn rates(done: u64, total: u64, secs: f64) -> (f64, f64) {
    if done == 0 || secs <= 0.0 {
        return (0.0, 0.0);
    }
    let fps = done as f64 / secs;
    let eta = total.saturating_sub(done) as f64 / fps;
    ((fps * 100.0).round() / 100.0, (eta * 10.0).round() / 10.0)
}

/// One-line stderr rendering of an event.
pub fn human(ev: &HelperEvent) -> String {
    match ev {
        HelperEvent::Start { command, version, .. } => format!("razor-cli {version}: {command}"),
        HelperEvent::Gpu { name, backend, driver_info, .. } => format!("gpu: {name} ({backend}, {driver_info})"),
        HelperEvent::Info { .. } => "info".into(),
        HelperEvent::Progress { stage, done, total, fps, eta_s } => {
            format!("{stage}: {done}/{total} ({fps:.1}/s, {eta_s:.0}s left)")
        }
        HelperEvent::Warn { message } => format!("warning: {message}"),
        HelperEvent::Done { elapsed_s, output, .. } => match output {
            Some(o) => format!("done in {elapsed_s:.2}s: {o}"),
            None => format!("done in {elapsed_s:.2}s"),
        },
        HelperEvent::Error { kind, message } => format!("error ({kind}): {message}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(p: Progress<Vec<u8>>) -> Vec<serde_json::Value> {
        String::from_utf8(p.into_inner()).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn one_json_object_per_line() {
        let mut p = Progress::new(Vec::new());
        p.start("render-frame", serde_json::json!({"t": 1.5}));
        p.warn("careful");
        p.error(&CliError::MissingMedia(vec!["/a.mov".into()]));
        let l = lines(p);
        assert_eq!(l.len(), 3);
        assert_eq!(l[0]["event"], "start");
        assert_eq!(l[0]["command"], "render-frame");
        assert_eq!(l[0]["detail"]["t"], 1.5);
        assert_eq!(l[1]["event"], "warn");
        assert_eq!(l[2]["event"], "error");
        assert_eq!(l[2]["kind"], "missing_media");
        assert_eq!(l[2]["message"], "missing on the helper: /a.mov");
    }

    #[test]
    fn progress_is_throttled_but_last_always_goes_out() {
        let mut p = Progress::new(Vec::new());
        p.min_interval = Duration::from_secs(3600);
        for i in 1..=100 {
            p.progress("render", i, 100);
        }
        let l = lines(p);
        assert_eq!(l.len(), 2, "first and last only");
        assert_eq!(l[0]["done"], 1);
        assert_eq!(l[1]["done"], 100);
        assert_eq!(l[1]["total"], 100);
        assert_eq!(l[1]["eta_s"], 0.0);
    }

    #[test]
    fn new_stage_resets_throttle() {
        let mut p = Progress::new(Vec::new());
        p.min_interval = Duration::from_secs(3600);
        p.progress("decode", 1, 10);
        p.progress("encode", 1, 10);
        let l = lines(p);
        assert_eq!(l.len(), 2);
        assert_eq!(l[1]["stage"], "encode");
    }

    #[test]
    fn rate_math() {
        assert_eq!(rates(0, 10, 1.0), (0.0, 0.0));
        assert_eq!(rates(30, 300, 1.0), (30.0, 9.0));
        assert_eq!(rates(300, 300, 10.0), (30.0, 0.0));
    }
}
