//! The export queue: jobs run one at a time on a worker thread, in the order they were added.
//! A job is any closure that exports (locally or on the helper), so the queue doesn't care where
//! the work happens. The UI polls `jobs()` for status and progress, or drains `events()`.

use crate::export::{CancelToken, ExportReport, Progress};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

pub type JobFn = Box<dyn FnOnce(&CancelToken, &mut dyn FnMut(&Progress)) -> anyhow::Result<ExportReport> + Send>;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobInfo {
    pub id: u64,
    pub name: String,
    pub state: JobState,
    pub progress: Option<Progress>,
    pub report: Option<ExportReport>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum QueueEvent {
    Started(u64),
    Progress(u64, Progress),
    Finished(u64, JobState),
}

struct Pending {
    id: u64,
    run: JobFn,
}

#[derive(Default)]
struct State {
    pending: VecDeque<Pending>,
    jobs: Vec<JobInfo>,
    running: Option<(u64, CancelToken)>,
    next_id: u64,
    shutdown: bool,
    listeners: Vec<mpsc::Sender<QueueEvent>>,
}

impl State {
    fn job_mut(&mut self, id: u64) -> Option<&mut JobInfo> {
        self.jobs.iter_mut().find(|j| j.id == id)
    }
    fn emit(&mut self, e: QueueEvent) {
        self.listeners.retain(|l| l.send(e.clone()).is_ok());
    }
}

pub struct ExportQueue {
    shared: Arc<(Mutex<State>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl Default for ExportQueue {
    fn default() -> Self {
        ExportQueue::new()
    }
}

impl ExportQueue {
    pub fn new() -> ExportQueue {
        let shared = Arc::new((Mutex::new(State { next_id: 1, ..Default::default() }), Condvar::new()));
        let s2 = shared.clone();
        let worker = std::thread::Builder::new().name("razor-export-queue".into()).spawn(move || worker(s2)).expect("spawn export queue");
        ExportQueue { shared, worker: Some(worker) }
    }

    /// Add a job to the end of the queue. Returns its id.
    pub fn push(&self, name: impl Into<String>, run: JobFn) -> u64 {
        let (m, cv) = &*self.shared;
        let mut s = m.lock().unwrap();
        let id = s.next_id;
        s.next_id += 1;
        s.jobs.push(JobInfo { id, name: name.into(), state: JobState::Queued, progress: None, report: None, error: None });
        s.pending.push_back(Pending { id, run });
        cv.notify_all();
        id
    }

    /// Cancel a queued job (it never runs) or the running one (it stops at the next frame).
    /// False if the job already finished.
    pub fn cancel(&self, id: u64) -> bool {
        let (m, cv) = &*self.shared;
        let mut s = m.lock().unwrap();
        if let Some(i) = s.pending.iter().position(|p| p.id == id) {
            s.pending.remove(i);
            if let Some(j) = s.job_mut(id) {
                j.state = JobState::Cancelled;
            }
            s.emit(QueueEvent::Finished(id, JobState::Cancelled));
            cv.notify_all();
            return true;
        }
        if let Some((rid, tok)) = &s.running {
            if *rid == id {
                tok.cancel();
                return true;
            }
        }
        false
    }

    /// Move a queued job to the front.
    pub fn run_next(&self, id: u64) -> bool {
        let (m, _) = &*self.shared;
        let mut s = m.lock().unwrap();
        if let Some(i) = s.pending.iter().position(|p| p.id == id) {
            let p = s.pending.remove(i).unwrap();
            s.pending.push_front(p);
            return true;
        }
        false
    }

    /// Snapshot of every job this queue has seen.
    pub fn jobs(&self) -> Vec<JobInfo> {
        self.shared.0.lock().unwrap().jobs.clone()
    }

    pub fn job(&self, id: u64) -> Option<JobInfo> {
        self.shared.0.lock().unwrap().jobs.iter().find(|j| j.id == id).cloned()
    }

    /// Forget finished jobs.
    pub fn clear_finished(&self) {
        let mut s = self.shared.0.lock().unwrap();
        s.jobs.retain(|j| matches!(j.state, JobState::Queued | JobState::Running));
    }

    /// A stream of queue events (started, progress, finished).
    pub fn events(&self) -> mpsc::Receiver<QueueEvent> {
        let (tx, rx) = mpsc::channel();
        self.shared.0.lock().unwrap().listeners.push(tx);
        rx
    }

    pub fn is_idle(&self) -> bool {
        let s = self.shared.0.lock().unwrap();
        s.pending.is_empty() && s.running.is_none()
    }

    /// Block until nothing is queued or running.
    pub fn wait_idle(&self) {
        let (m, cv) = &*self.shared;
        let mut s = m.lock().unwrap();
        while !(s.pending.is_empty() && s.running.is_none()) {
            s = cv.wait(s).unwrap();
        }
    }
}

impl Drop for ExportQueue {
    fn drop(&mut self) {
        {
            let (m, cv) = &*self.shared;
            let mut s = m.lock().unwrap();
            s.shutdown = true;
            s.pending.clear();
            if let Some((_, t)) = &s.running {
                t.cancel();
            }
            cv.notify_all();
        }
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn worker(shared: Arc<(Mutex<State>, Condvar)>) {
    let (m, cv) = &*shared;
    loop {
        let (id, run, token) = {
            let mut s = m.lock().unwrap();
            loop {
                if s.shutdown {
                    return;
                }
                if let Some(p) = s.pending.pop_front() {
                    let token = CancelToken::new();
                    s.running = Some((p.id, token.clone()));
                    if let Some(j) = s.job_mut(p.id) {
                        j.state = JobState::Running;
                    }
                    s.emit(QueueEvent::Started(p.id));
                    break (p.id, p.run, token);
                }
                s = cv.wait(s).unwrap();
            }
        };
        let sh = shared.clone();
        let mut on_progress = move |p: &Progress| {
            let mut s = sh.0.lock().unwrap();
            if let Some(j) = s.job_mut(id) {
                j.progress = Some(p.clone());
            }
            s.emit(QueueEvent::Progress(id, p.clone()));
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&token, &mut on_progress)));
        let mut s = m.lock().unwrap();
        let state = match &result {
            Ok(Ok(_)) => JobState::Done,
            _ if token.is_cancelled() => JobState::Cancelled,
            _ => JobState::Failed,
        };
        if let Some(j) = s.job_mut(id) {
            j.state = state;
            match result {
                Ok(Ok(r)) => j.report = Some(r),
                Ok(Err(e)) => j.error = Some(format!("{e:#}")),
                Err(_) => j.error = Some("the export panicked".into()),
            }
        }
        s.running = None;
        s.emit(QueueEvent::Finished(id, state));
        cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::Stage;
    use std::time::Duration;

    fn job(ms: u64, fail: bool, log: Arc<Mutex<Vec<u64>>>, tag: u64) -> JobFn {
        Box::new(move |cancel, progress| {
            log.lock().unwrap().push(tag);
            for i in 0..10 {
                if cancel.is_cancelled() {
                    anyhow::bail!("cancelled");
                }
                progress(&Progress { stage: Stage::Rendering, done: i, total: 10, elapsed_secs: 0.0, fps: 0.0, eta_secs: None });
                std::thread::sleep(Duration::from_millis(ms / 10));
            }
            if fail {
                anyhow::bail!("boom");
            }
            Ok(ExportReport { preset: format!("job{tag}"), ..Default::default() })
        })
    }

    #[test]
    fn runs_one_at_a_time_in_order() {
        let q = ExportQueue::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        let events = q.events();
        let a = q.push("a", job(50, false, log.clone(), 1));
        let b = q.push("b", job(10, true, log.clone(), 2));
        let c = q.push("c", job(10, false, log.clone(), 3));
        q.wait_idle();
        assert_eq!(*log.lock().unwrap(), vec![1, 2, 3]);
        assert_eq!(q.job(a).unwrap().state, JobState::Done);
        assert_eq!(q.job(a).unwrap().report.unwrap().preset, "job1");
        assert_eq!(q.job(b).unwrap().state, JobState::Failed);
        assert_eq!(q.job(b).unwrap().error.unwrap(), "boom");
        assert_eq!(q.job(c).unwrap().state, JobState::Done);
        // Never two running at once: every Started is followed by its own Finished.
        let mut running: Option<u64> = None;
        for e in events.try_iter() {
            match e {
                QueueEvent::Started(id) => {
                    assert!(running.is_none());
                    running = Some(id);
                }
                QueueEvent::Finished(id, _) => {
                    assert_eq!(running, Some(id));
                    running = None;
                }
                QueueEvent::Progress(id, _) => assert_eq!(running, Some(id)),
            }
        }
    }

    #[test]
    fn cancel_queued_and_running() {
        let q = ExportQueue::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        let a = q.push("a", job(2000, false, log.clone(), 1));
        let b = q.push("b", job(10, false, log.clone(), 2));
        while q.job(a).unwrap().state != JobState::Running {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(q.cancel(b));
        assert!(q.cancel(a));
        q.wait_idle();
        assert_eq!(q.job(a).unwrap().state, JobState::Cancelled);
        assert_eq!(q.job(b).unwrap().state, JobState::Cancelled);
        assert_eq!(*log.lock().unwrap(), vec![1]);
        assert!(!q.cancel(a));
    }

    #[test]
    fn run_next_reorders() {
        let q = ExportQueue::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        let a = q.push("a", job(100, false, log.clone(), 1));
        q.push("b", job(10, false, log.clone(), 2));
        let c = q.push("c", job(10, false, log.clone(), 3));
        while q.job(a).unwrap().state != JobState::Running {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(q.run_next(c));
        q.wait_idle();
        let l = log.lock().unwrap().clone();
        assert_eq!(l[0], 1);
        assert_eq!(&l[1..], &[3, 2]);
    }
}
