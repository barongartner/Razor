//! Background work for the dialogs: one worker thread per task, progress and the result come
//! back over a channel, and a cancel flag the worker checks. The UI thread polls once a frame
//! and never blocks.

use crossbeam_channel::{Receiver, Sender};
use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

enum Msg<P, R> {
    Progress(P),
    Done(R),
}

/// What the worker holds: send progress, check for cancel.
pub struct Reporter<P> {
    tx: Sender<Msg<P, ()>>,
    ctx: Option<egui::Context>,
    cancel: Arc<AtomicBool>,
}

impl<P> Reporter<P> {
    pub fn send(&self, p: P) {
        let _ = self.tx.send(Msg::Progress(p));
        if let Some(c) = &self.ctx {
            c.request_repaint();
        }
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }
}

pub struct Task<P, R> {
    progress_rx: Receiver<Msg<P, ()>>,
    done_rx: Receiver<Msg<(), R>>,
    cancel: Arc<AtomicBool>,
    /// The latest progress the worker sent.
    pub progress: Option<P>,
    /// Set once the worker returned.
    pub result: Option<R>,
    pub started: Instant,
}

impl<P: Send + 'static, R: Send + 'static> Task<P, R> {
    /// Run `f` on a new thread named `name`. `ctx` (when given) repaints on every message.
    pub fn spawn(name: &str, ctx: Option<egui::Context>, f: impl FnOnce(&Reporter<P>) -> R + Send + 'static) -> Task<P, R> {
        let (ptx, prx) = crossbeam_channel::unbounded();
        let (dtx, drx) = crossbeam_channel::bounded(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let rep = Reporter { tx: ptx, ctx: ctx.clone(), cancel: cancel.clone() };
        std::thread::Builder::new()
            .name(format!("razor-{name}"))
            .spawn(move || {
                let r = f(&rep);
                let _ = dtx.send(Msg::Done(r));
                if let Some(c) = ctx {
                    c.request_repaint();
                }
            })
            .expect("spawn worker thread");
        Task { progress_rx: prx, done_rx: drx, cancel, progress: None, result: None, started: Instant::now() }
    }
}

impl<P, R> Task<P, R> {
    /// Take new messages. True on the frame the result arrives.
    pub fn poll(&mut self) -> bool {
        while let Ok(m) = self.progress_rx.try_recv() {
            if let Msg::Progress(p) = m {
                self.progress = Some(p);
            }
        }
        if self.result.is_none() {
            if let Ok(Msg::Done(r)) = self.done_rx.try_recv() {
                self.result = Some(r);
                return true;
            }
        }
        false
    }
    pub fn running(&self) -> bool {
        self.result.is_none()
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn cancelling(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) && self.running()
    }
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }
    /// The result, once, leaving `None` behind.
    pub fn take(&mut self) -> Option<R> {
        self.result.take()
    }
}

/// Bytes as people read them: 512 B, 3.4 MB, 1.25 GB.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1000.0 && u + 1 < UNITS.len() {
        v /= 1000.0;
        u += 1;
    }
    match u {
        0 => format!("{n} B"),
        _ if v >= 100.0 => format!("{v:.0} {}", UNITS[u]),
        _ if v >= 10.0 => format!("{v:.1} {}", UNITS[u]),
        _ => format!("{v:.2} {}", UNITS[u]),
    }
}

/// Seconds as `1:05` or `1:02:03`.
pub fn clock(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn wait<P, R>(t: &mut Task<P, R>) {
        let t0 = Instant::now();
        while !t.poll() {
            assert!(t0.elapsed() < Duration::from_secs(5), "task never finished");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn progress_then_result() {
        let mut t: Task<u32, &str> = Task::spawn("t", None, |r| {
            for i in 0..5 {
                r.send(i);
            }
            "done"
        });
        wait(&mut t);
        assert_eq!(t.progress, Some(4));
        assert!(!t.running());
        assert_eq!(t.take(), Some("done"));
        assert_eq!(t.take(), None);
    }

    #[test]
    fn cancel_reaches_the_worker() {
        let mut t: Task<(), bool> = Task::spawn("t", None, |r| {
            let t0 = Instant::now();
            while !r.cancelled() {
                if t0.elapsed() > Duration::from_secs(5) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            true
        });
        t.cancel();
        assert!(t.cancelling());
        wait(&mut t);
        assert_eq!(t.take(), Some(true));
    }

    #[test]
    fn sizes_and_clocks_read_well() {
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(3_400_000), "3.40 MB");
        assert_eq!(bytes(12_500_000_000), "12.5 GB");
        assert_eq!(bytes(250_000_000_000), "250 GB");
        assert_eq!(clock(65.0), "1:05");
        assert_eq!(clock(3723.0), "1:02:03");
    }
}
