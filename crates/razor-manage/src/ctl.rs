//! Progress, cancel and errors for long jobs (copying, trimming, packing).
//!
//! A job takes a `Ctl`: it reports `Progress` through a callback (at most about ten times a
//! second, plus every file boundary) and checks the `Cancel` flag between chunks. A cancelled
//! job deletes the partial file it was writing and returns `ManageError::Cancelled`; files it
//! already finished stay (a rerun skips them).

use serde::Serialize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, thiserror::Error)]
pub enum ManageError {
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Invalid(String),
    #[error("{context}: {source}")]
    Io { context: String, source: std::io::Error },
    /// FFmpeg or ffprobe failed or said something we couldn't read.
    #[error("{0}")]
    Tool(String),
    /// The render helper couldn't be reached or its job failed.
    #[error("render helper: {0}")]
    Helper(String),
}

pub type Result<T> = std::result::Result<T, ManageError>;

pub(crate) trait IoContext<T> {
    fn ctx(self, what: impl FnOnce() -> String) -> Result<T>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn ctx(self, what: impl FnOnce() -> String) -> Result<T> {
        self.map_err(|source| ManageError::Io { context: what(), source })
    }
}

pub(crate) fn invalid(msg: impl Into<String>) -> ManageError {
    ManageError::Invalid(msg.into())
}

/// Shared stop button. Clone it into the UI; `cancel()` from any thread.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Cancel {
        Cancel::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Reading files to plan (keyframes, sizes, folder searches).
    Scan,
    Copy,
    /// Stream copy of the used range.
    Cut,
    /// Exact trim to an intermediate on the render helper.
    Transcode,
    /// Comparing frames before and after.
    Verify,
    Pack,
    Unpack,
    Clean,
}

#[derive(Clone, Debug, Serialize)]
pub struct Progress {
    pub stage: Stage,
    /// Bytes (or, for transcodes and verification, the job's own units) done and in total.
    pub done: u64,
    pub total: u64,
    pub files_done: usize,
    pub files_total: usize,
    /// File being worked on.
    pub file: String,
}

impl Progress {
    pub fn fraction(&self) -> f64 {
        if self.total == 0 { 0.0 } else { (self.done as f64 / self.total as f64).clamp(0.0, 1.0) }
    }
}

/// What a job reports to and listens to.
pub struct Ctl<'a> {
    pub cancel: Cancel,
    on_progress: Box<dyn FnMut(&Progress) + Send + 'a>,
    last: Option<Instant>,
}

impl<'a> Ctl<'a> {
    pub fn new(cancel: Cancel, on_progress: impl FnMut(&Progress) + Send + 'a) -> Ctl<'a> {
        Ctl { cancel, on_progress: Box::new(on_progress), last: None }
    }
    /// No progress, never cancelled (tests, quick jobs).
    pub fn quiet() -> Ctl<'static> {
        Ctl { cancel: Cancel::new(), on_progress: Box::new(|_| {}), last: None }
    }
    pub fn check(&self) -> Result<()> {
        if self.cancel.is_cancelled() { Err(ManageError::Cancelled) } else { Ok(()) }
    }
    /// Throttled to about ten a second unless `force` (file boundaries, the last update).
    pub fn report(&mut self, p: Progress, force: bool) {
        let now = Instant::now();
        if !force && self.last.map(|l| now - l < Duration::from_millis(100)).unwrap_or(false) {
            return;
        }
        self.last = Some(now);
        (self.on_progress)(&p);
    }
}
