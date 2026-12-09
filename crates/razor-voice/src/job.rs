//! Background jobs with progress and cancel. `Job` is a cheap handle (clone it into the UI);
//! the work runs on its own thread.

use crate::VoiceError;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Queued,
    /// Checking the helper is up and has the Speech Generator.
    Connecting,
    /// First use: setting the helper up (a few minutes, once).
    Installing,
    Uploading,
    /// Waiting its turn on the helper (another heavy job holds the lock, or RAM is short).
    Waiting,
    /// Loading the model.
    Loading,
    Speaking,
    /// Loudness, resampling, writing the WAV.
    Finishing,
    Downloading,
    Done,
    Failed,
    Cancelled,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::Queued => "Queued",
            Stage::Connecting => "Connecting to the helper",
            Stage::Installing => "Setting up the helper (first time only)",
            Stage::Uploading => "Sending the script",
            Stage::Waiting => "Waiting for the helper",
            Stage::Loading => "Loading the voice",
            Stage::Speaking => "Speaking",
            Stage::Finishing => "Finishing the audio",
            Stage::Downloading => "Copying the audio back",
            Stage::Done => "Done",
            Stage::Failed => "Failed",
            Stage::Cancelled => "Cancelled",
        }
    }
    pub fn is_final(self) -> bool {
        matches!(self, Stage::Done | Stage::Failed | Stage::Cancelled)
    }
    /// Where the progress bar sits when this stage starts.
    fn base(self) -> f32 {
        match self {
            Stage::Queued => 0.0,
            Stage::Connecting => 0.01,
            Stage::Installing => 0.02,
            Stage::Uploading => 0.03,
            Stage::Waiting => 0.04,
            Stage::Loading => 0.06,
            Stage::Speaking => 0.10,
            Stage::Finishing => 0.92,
            Stage::Downloading => 0.96,
            Stage::Done => 1.0,
            Stage::Failed | Stage::Cancelled => 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Progress {
    pub stage: Stage,
    /// Chunks spoken (or previews made) out of `total`.
    pub done: u32,
    pub total: u32,
    /// 0 to 1 for the progress bar.
    pub fraction: f32,
    /// Extra detail: the error message, the setup step.
    pub note: Option<String>,
}

impl Progress {
    /// "Speaking 3/7", "Waiting for the helper".
    pub fn describe(&self) -> String {
        let mut s = self.stage.label().to_string();
        if self.stage == Stage::Speaking && self.total > 0 {
            s.push_str(&format!(" {}/{}", self.done, self.total));
        }
        if let Some(n) = &self.note {
            s.push_str(": ");
            s.push_str(n);
        }
        s
    }
}

struct Shared {
    progress: Mutex<Progress>,
    cancel: AtomicBool,
}

/// What the work closure uses to report progress and notice a cancel.
#[derive(Clone)]
pub struct JobCtx {
    shared: Arc<Shared>,
}

impl JobCtx {
    pub fn stage(&self, stage: Stage) {
        let mut p = self.shared.progress.lock().unwrap();
        if p.stage.is_final() {
            return;
        }
        p.stage = stage;
        p.note = None;
        if stage != Stage::Failed && stage != Stage::Cancelled {
            // The bar never goes backwards (an install can come after a connect, and so on).
            p.fraction = p.fraction.max(stage.base());
        }
    }
    /// Chunks done out of total, during Speaking.
    pub fn progress(&self, done: u32, total: u32) {
        let mut p = self.shared.progress.lock().unwrap();
        if p.stage.is_final() {
            return;
        }
        p.done = done;
        p.total = total;
        if p.stage == Stage::Speaking && total > 0 {
            let f = Stage::Speaking.base() + 0.80 * (done.min(total) as f32 / total as f32);
            p.fraction = p.fraction.max(f);
        }
    }
    pub fn note(&self, note: impl Into<String>) {
        self.shared.progress.lock().unwrap().note = Some(note.into());
    }
    pub fn cancelled(&self) -> bool {
        self.shared.cancel.load(Ordering::Relaxed)
    }
    pub fn cancel_flag(&self) -> &AtomicBool {
        &self.shared.cancel
    }
    /// `Err(Cancelled)` once cancel was asked for: `ctx.check()?` between steps.
    pub fn check(&self) -> Result<(), VoiceError> {
        if self.cancelled() { Err(VoiceError::Cancelled) } else { Ok(()) }
    }
}

type Outcome<T> = Arc<(Mutex<Option<Result<T, VoiceError>>>, Condvar)>;

/// A running (or finished) job.
pub struct Job<T> {
    ctx: JobCtx,
    outcome: Outcome<T>,
}

impl<T> Clone for Job<T> {
    fn clone(&self) -> Self {
        Job { ctx: self.ctx.clone(), outcome: self.outcome.clone() }
    }
}

impl<T: Send + 'static> Job<T> {
    fn new() -> Job<T> {
        let shared = Arc::new(Shared {
            progress: Mutex::new(Progress { stage: Stage::Queued, done: 0, total: 0, fraction: 0.0, note: None }),
            cancel: AtomicBool::new(false),
        });
        Job { ctx: JobCtx { shared }, outcome: Arc::new((Mutex::new(None), Condvar::new())) }
    }

    fn finish(ctx: &JobCtx, outcome: &Outcome<T>, r: Result<T, VoiceError>) {
        {
            let mut p = ctx.shared.progress.lock().unwrap();
            match &r {
                Ok(_) => {
                    p.stage = Stage::Done;
                    p.fraction = 1.0;
                    p.note = None;
                }
                Err(VoiceError::Cancelled) => {
                    p.stage = Stage::Cancelled;
                    p.note = None;
                }
                Err(e) => {
                    p.stage = Stage::Failed;
                    p.note = Some(e.to_string());
                }
            }
        }
        let (m, cv) = &**outcome;
        *m.lock().unwrap() = Some(r);
        cv.notify_all();
    }

    /// Run `work` on a new thread.
    pub fn spawn(work: impl FnOnce(&JobCtx) -> Result<T, VoiceError> + Send + 'static) -> Job<T> {
        let job = Job::new();
        let (ctx, outcome) = (job.ctx.clone(), job.outcome.clone());
        std::thread::Builder::new()
            .name("razor-voice".into())
            .spawn(move || {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ctx.check()?;
                    work(&ctx)
                }))
                .unwrap_or_else(|_| Err(VoiceError::Io("the speech job crashed".into())));
                let r = if ctx.cancelled() && r.is_err() { Err(VoiceError::Cancelled) } else { r };
                Job::finish(&ctx, &outcome, r);
            })
            .expect("spawn razor-voice thread");
        job
    }

    /// A job that's already over (a cache hit, or a request refused before it started).
    pub fn ready(r: Result<T, VoiceError>) -> Job<T> {
        let job = Job::new();
        Job::finish(&job.ctx, &job.outcome, r);
        job
    }

    pub fn progress(&self) -> Progress {
        self.ctx.shared.progress.lock().unwrap().clone()
    }

    /// Ask the job to stop. It stops at the next check (the helper's process is killed too).
    pub fn cancel(&self) {
        self.ctx.shared.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_finished(&self) -> bool {
        self.outcome.0.lock().unwrap().is_some()
    }
}

impl<T: Clone + Send + 'static> Job<T> {
    /// The result once finished, without blocking.
    pub fn try_result(&self) -> Option<Result<T, VoiceError>> {
        self.outcome.0.lock().unwrap().clone()
    }

    /// Block until it's done.
    pub fn wait(&self) -> Result<T, VoiceError> {
        let (m, cv) = &*self.outcome;
        let mut g = m.lock().unwrap();
        while g.is_none() {
            g = cv.wait(g).unwrap();
        }
        g.clone().unwrap()
    }

    /// Block up to `timeout`; None when still running.
    pub fn wait_timeout(&self, timeout: Duration) -> Option<Result<T, VoiceError>> {
        let (m, cv) = &*self.outcome;
        let g = m.lock().unwrap();
        let (g, _) = cv.wait_timeout_while(g, timeout, |o| o.is_none()).unwrap();
        g.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_cancel_result() {
        let job: Job<u32> = Job::spawn(|ctx| {
            ctx.stage(Stage::Speaking);
            for i in 0..=4 {
                ctx.progress(i, 4);
                std::thread::sleep(Duration::from_millis(5));
            }
            ctx.stage(Stage::Finishing);
            Ok(7)
        });
        assert_eq!(job.wait(), Ok(7));
        let p = job.progress();
        assert_eq!((p.stage, p.fraction, p.done, p.total), (Stage::Done, 1.0, 4, 4));
        assert!(job.is_finished());

        // Cancel lands at the next check, and the job reports Cancelled.
        let job: Job<u32> = Job::spawn(|ctx| {
            ctx.stage(Stage::Speaking);
            for i in 0..1000 {
                ctx.check()?;
                ctx.progress(i, 1000);
                std::thread::sleep(Duration::from_millis(2));
            }
            Ok(1)
        });
        // Wait until it's under way (the PC may be busy, so no fixed sleep).
        let t0 = std::time::Instant::now();
        while job.progress().done < 2 {
            assert!(t0.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(2));
        }
        let mid = job.progress();
        assert_eq!(mid.stage, Stage::Speaking);
        assert!(mid.fraction > 0.1 && mid.fraction < 0.9, "{}", mid.fraction);
        job.cancel();
        assert_eq!(job.wait(), Err(VoiceError::Cancelled));
        assert_eq!(job.progress().stage, Stage::Cancelled);

        // Failures carry their message; panics don't take the app down.
        let job: Job<u32> = Job::spawn(|_| Err(VoiceError::Helper("helper is off".into())));
        assert!(job.wait().is_err());
        assert_eq!(job.progress().describe(), "Failed: render helper: helper is off");
        let job: Job<u32> = Job::spawn(|_| panic!("boom"));
        assert!(matches!(job.wait(), Err(VoiceError::Io(_))));
        assert_eq!(Job::ready(Ok(3u32)).try_result(), Some(Ok(3)));
    }

    #[test]
    fn bar_never_goes_back() {
        let job: Job<()> = Job::spawn(|ctx| {
            ctx.stage(Stage::Speaking);
            ctx.progress(3, 4);
            let before = ctx.shared.progress.lock().unwrap().fraction;
            ctx.stage(Stage::Loading);
            assert_eq!(ctx.shared.progress.lock().unwrap().fraction, before);
            Ok(())
        });
        assert_eq!(job.wait_timeout(Duration::from_secs(5)), Some(Ok(())));
    }
}
