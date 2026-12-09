//! A few worker threads for History's big compares. Started on first use; idle workers sleep
//! on a condition variable (no CPU while idle). Spawning threads per call costs more than the
//! work they would share, so they are kept.
//!
//! `map` lends borrowed data to the workers. That is sound because it never returns (or
//! unwinds) before every job it handed out has finished: a guard waits for them in its `drop`.

use std::any::Any;
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

type Job = Box<dyn FnOnce() + Send + 'static>;

struct Pool {
    queue: Mutex<VecDeque<Job>>,
    ready: Condvar,
    workers: usize,
}

thread_local! {
    /// Set on pool workers and while a `map` runs: nested `map`s run inline.
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

fn pool() -> &'static Pool {
    static POOL: OnceLock<&'static Pool> = OnceLock::new();
    POOL.get_or_init(|| {
        let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 4) - 1;
        let p: &'static Pool = Box::leak(Box::new(Pool { queue: Mutex::new(VecDeque::new()), ready: Condvar::new(), workers }));
        for i in 0..workers {
            let spawned = std::thread::Builder::new().name(format!("razor-history-{i}")).spawn(move || {
                BUSY.with(|b| b.set(true));
                loop {
                    let job = {
                        let mut q = p.queue.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(j) = q.pop_front() {
                                break j;
                            }
                            q = p.ready.wait(q).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    job();
                }
            });
            if spawned.is_err() {
                // No threads: `map` still works, the caller runs every job itself.
                break;
            }
        }
        p
    })
}

/// Counts unfinished jobs of one `map` call and keeps the first panic.
struct Latch {
    left: Mutex<(usize, Option<Box<dyn Any + Send>>)>,
    done: Condvar,
}

/// Waits for every job of the call in `drop`, so borrowed data outlives them even when the
/// caller's own share panics.
struct Wait<'a>(&'a Arc<Latch>, &'a Pool);

impl Drop for Wait<'_> {
    fn drop(&mut self) {
        loop {
            // Run queued jobs (ours or anyone's) rather than sleep while they wait.
            let job = self.1.queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
            match job {
                Some(j) => j(),
                None => break,
            }
        }
        let mut left = self.0.left.lock().unwrap_or_else(|e| e.into_inner());
        while left.0 > 0 {
            left = self.0.done.wait(left).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Run `f` over the groups, one group per job, and return the results in group order. Groups
/// beyond the first go to the workers; the caller runs the first and helps with the rest.
pub(crate) fn map<I: Send, O: Send>(groups: Vec<Vec<I>>, f: &(impl Fn(I) -> O + Sync)) -> Vec<Vec<O>> {
    let p = pool();
    if groups.len() < 2 || p.workers == 0 || BUSY.with(|b| b.get()) {
        return groups.into_iter().map(|g| g.into_iter().map(f).collect()).collect();
    }
    BUSY.with(|b| b.set(true));
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            BUSY.with(|b| b.set(false));
        }
    }
    let _reset = Reset;

    let n = groups.len();
    let results: Vec<Mutex<Option<Vec<O>>>> = (0..n).map(|_| Mutex::new(None)).collect();
    let latch = Arc::new(Latch { left: Mutex::new((n - 1, None)), done: Condvar::new() });
    let mut groups = groups.into_iter();
    let first = groups.next().unwrap();
    {
        let wait = Wait(&latch, p);
        let results = &results;
        for (k, g) in groups.enumerate() {
            let latch = latch.clone();
            let job: Box<dyn FnOnce() + Send + '_> = Box::new(move || {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| g.into_iter().map(f).collect::<Vec<O>>()));
                let mut left = latch.left.lock().unwrap_or_else(|e| e.into_inner());
                match r {
                    Ok(v) => *results[k + 1].lock().unwrap_or_else(|e| e.into_inner()) = Some(v),
                    Err(e) => {
                        left.1.get_or_insert(e);
                    }
                }
                left.0 -= 1;
                latch.done.notify_all();
            });
            // SAFETY: the job borrows `f`, `results` and the items in `g`, all of which outlive
            // `wait`, and `wait` does not let this function return or unwind until the latch
            // says every job has run.
            let job: Job = unsafe { std::mem::transmute::<Box<dyn FnOnce() + Send + '_>, Job>(job) };
            p.queue.lock().unwrap_or_else(|e| e.into_inner()).push_back(job);
            p.ready.notify_one();
        }
        let mine: Vec<O> = first.into_iter().map(f).collect();
        *results[0].lock().unwrap_or_else(|e| e.into_inner()) = Some(mine);
        drop(wait);
    }
    if let Some(e) = latch.left.lock().unwrap_or_else(|e| e.into_inner()).1.take() {
        std::panic::resume_unwind(e);
    }
    results.into_iter().map(|r| r.into_inner().unwrap_or_else(|e| e.into_inner()).expect("every job ran")).collect()
}

/// Threads `map` can use, the caller included.
pub(crate) fn threads() -> usize {
    pool().workers + 1
}
