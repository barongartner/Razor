//! `DecodePool`: background threads that decode frames on request and send them back on a
//! channel. Requests in a lane can be superseded (scrubbing: only the newest position
//! matters), and stale ones stop mid-decode.
//!
//! Each worker borrows an open decoder for the file it needs. A file has at most one decoder
//! busy at a time per decoder group (`FrameRequest::group`), so requests for one clip run in
//! order on the same decoder and sequential playback never re-seeks. Two groups reading one file
//! (the source monitor playing a clip the program monitor shows paused) get a decoder each
//! instead of dragging one back and forth. Idle decoders stay open (up to `max_decoders`, least
//! recently used closed first).

use crate::cache::FrameCache;
use crate::frame::VideoFrame;
use crate::hw::HwDecode;
use crate::video::{DecoderOptions, VideoDecoder};
use crossbeam_channel::Sender;
use parking_lot::{Condvar, Mutex};
use razor_core::{MediaId, Time};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread::JoinHandle;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Accuracy {
    /// The exact frame showing at the time (playback, paused viewer, export).
    Exact,
    /// The keyframe at or before the time: one frame of decoding (scrubbing, thumbnails).
    Fast,
}

#[derive(Clone, Debug)]
pub struct FrameRequest {
    pub media: MediaId,
    /// File to decode: the original, or its proxy when `proxy` is set.
    pub path: PathBuf,
    pub proxy: bool,
    /// Source time.
    pub time: Time,
    pub accuracy: Accuracy,
    /// Cancellation group (one per viewer or layer). `replace_lane` cancels the lane's older
    /// requests.
    pub lane: u64,
    /// Higher runs first; equal priorities run in request order.
    pub priority: i32,
    /// Decoder group: requests for one file in one group share a decoder (in order); another
    /// group gets its own. 0 for anything that doesn't care.
    pub group: u64,
}

pub type RequestId = u64;

#[derive(Clone, Debug)]
pub struct FrameReply {
    pub id: RequestId,
    pub media: MediaId,
    pub time: Time,
    pub proxy: bool,
    pub accuracy: Accuracy,
    pub lane: u64,
    pub result: Result<VideoFrame, String>,
    /// Served straight from the cache without decoding.
    pub from_cache: bool,
}

#[derive(Clone, Debug)]
pub struct PoolConfig {
    pub workers: usize,
    /// Open decoders kept around (busy plus idle).
    pub max_decoders: usize,
    /// Decoders allowed on the GPU's video block at once; more open in software. QuickSync on
    /// the HD 4600 does about 118 fps of 1080p H.264, so two 30 or 60 fps layers fit.
    pub max_hw_decoders: usize,
    pub decoder: DecoderOptions,
}

impl Default for PoolConfig {
    fn default() -> Self {
        PoolConfig { workers: 3, max_decoders: 8, max_hw_decoders: 2, decoder: DecoderOptions::default() }
    }
}

type DecKey = (PathBuf, bool, u64);

/// A pool-owned decoder; releases its hardware slot when dropped.
struct Pooled {
    dec: VideoDecoder,
    hw_slot: Option<Arc<AtomicUsize>>,
}

impl Pooled {
    /// Give the hardware slot back if the decoder fell back to software.
    fn refresh(&mut self) {
        if !self.dec.hw_requested()
            && let Some(c) = self.hw_slot.take()
        {
            c.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl Drop for Pooled {
    fn drop(&mut self) {
        if let Some(c) = self.hw_slot.take() {
            c.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

struct Job {
    id: RequestId,
    seq: u64,
    req: FrameRequest,
    reply: Sender<FrameReply>,
    cancel: Arc<AtomicBool>,
}

struct Idle {
    key: DecKey,
    dec: Pooled,
    used: u64,
}

struct State {
    queue: Vec<Job>,
    running: Vec<(RequestId, u64, Arc<AtomicBool>)>,
    idle: Vec<Idle>,
    busy: HashMap<DecKey, usize>,
    open: usize,
    tick: u64,
    shutdown: bool,
}

struct Shared {
    state: Mutex<State>,
    cv: Condvar,
    cache: Arc<FrameCache>,
    cfg: PoolConfig,
    next_id: AtomicU64,
    decoded: AtomicU64,
    seeks: AtomicU64,
    hw_open: Arc<AtomicUsize>,
}

pub struct DecodePool {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl DecodePool {
    pub fn new(cfg: PoolConfig, cache: Arc<FrameCache>) -> DecodePool {
        let workers = cfg.workers.max(1);
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                queue: Vec::new(),
                running: Vec::new(),
                idle: Vec::new(),
                busy: HashMap::new(),
                open: 0,
                tick: 0,
                shutdown: false,
            }),
            cv: Condvar::new(),
            cache,
            cfg,
            next_id: AtomicU64::new(1),
            decoded: AtomicU64::new(0),
            seeks: AtomicU64::new(0),
            hw_open: Arc::new(AtomicUsize::new(0)),
        });
        let threads = (0..workers)
            .map(|i| {
                let s = shared.clone();
                std::thread::Builder::new().name(format!("razor-decode-{i}")).spawn(move || worker(s)).expect("spawn decode worker")
            })
            .collect();
        DecodePool { shared, threads }
    }

    pub fn cache(&self) -> &Arc<FrameCache> {
        &self.shared.cache
    }

    /// Ask for a frame. The reply arrives on `reply` (at once when it's cached). Cancelled
    /// requests get no reply.
    pub fn request(&self, req: FrameRequest, reply: &Sender<FrameReply>) -> RequestId {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        if let Some(f) = self.shared.cache.get_at(req.media, req.proxy, req.time) {
            let _ = reply.send(make_reply(id, &req, Ok(f), true));
            return id;
        }
        let mut st = self.shared.state.lock();
        st.tick += 1;
        let seq = st.tick;
        st.queue.push(Job { id, seq, req, reply: reply.clone(), cancel: Arc::new(AtomicBool::new(false)) });
        drop(st);
        self.shared.cv.notify_one();
        id
    }

    /// Cancel everything pending or running in `lane`, then request.
    pub fn replace_lane(&self, req: FrameRequest, reply: &Sender<FrameReply>) -> RequestId {
        self.cancel_lane(req.lane);
        self.request(req, reply)
    }

    pub fn cancel(&self, id: RequestId) {
        let mut st = self.shared.state.lock();
        st.queue.retain(|j| j.id != id);
        for (rid, _, c) in &st.running {
            if *rid == id {
                c.store(true, Ordering::Relaxed);
            }
        }
    }

    pub fn cancel_lane(&self, lane: u64) {
        let mut st = self.shared.state.lock();
        st.queue.retain(|j| j.req.lane != lane);
        for (_, l, c) in &st.running {
            if *l == lane {
                c.store(true, Ordering::Relaxed);
            }
        }
    }

    /// Requests waiting (not counting ones being decoded).
    pub fn pending(&self) -> usize {
        self.shared.state.lock().queue.len()
    }

    /// Frames decoded by the pool so far (not cache hits).
    pub fn decoded(&self) -> u64 {
        self.shared.decoded.load(Ordering::Relaxed)
    }

    /// Container seeks the pool's decoders made so far (playback in order makes none).
    pub fn seeks(&self) -> u64 {
        self.shared.seeks.load(Ordering::Relaxed)
    }

    /// Open decoders (busy and idle).
    pub fn open_decoders(&self) -> usize {
        self.shared.state.lock().open
    }

    /// Open decoders running on the GPU's video block.
    pub fn hw_decoders(&self) -> usize {
        self.shared.hw_open.load(Ordering::Relaxed)
    }

    /// Close idle decoders of a file (it changed on disk or was relinked).
    pub fn forget_file(&self, path: &std::path::Path) {
        let gone: Vec<Idle> = {
            let mut st = self.shared.state.lock();
            let (gone, keep): (Vec<Idle>, Vec<Idle>) = std::mem::take(&mut st.idle).into_iter().partition(|i| i.key.0 == path);
            st.idle = keep;
            st.open -= gone.len();
            gone
        };
        drop(gone);
    }
}

impl Drop for DecodePool {
    fn drop(&mut self) {
        {
            let mut st = self.shared.state.lock();
            st.shutdown = true;
            st.queue.clear();
            for (_, _, c) in &st.running {
                c.store(true, Ordering::Relaxed);
            }
        }
        self.shared.cv.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn make_reply(id: RequestId, req: &FrameRequest, result: Result<VideoFrame, String>, from_cache: bool) -> FrameReply {
    FrameReply { id, media: req.media, time: req.time, proxy: req.proxy, accuracy: req.accuracy, lane: req.lane, result, from_cache }
}

/// Index of the job to run next: highest priority, then oldest, skipping files whose decoder
/// is busy.
fn pick(st: &State) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, j) in st.queue.iter().enumerate() {
        if st.busy.iter().any(|(k, n)| *n > 0 && k.1 == j.req.proxy && k.2 == j.req.group && k.0 == j.req.path) {
            continue;
        }
        best = match best {
            None => Some(i),
            Some(b) => {
                let o = &st.queue[b];
                if (j.req.priority, std::cmp::Reverse(j.seq)) > (o.req.priority, std::cmp::Reverse(o.seq)) { Some(i) } else { Some(b) }
            }
        };
    }
    best
}

/// `RAZOR_DECODE_LOG=1`: print when each request starts and ends on a worker.
fn pool_log() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RAZOR_DECODE_LOG").is_some())
}

fn worker(s: Arc<Shared>) {
    loop {
        // Take a job and the decoder it needs.
        let (job, dec, mut evicted) = {
            let mut st = s.state.lock();
            let idx = loop {
                if st.shutdown {
                    return;
                }
                if let Some(i) = pick(&st) {
                    break i;
                }
                s.cv.wait(&mut st);
            };
            let job = st.queue.remove(idx);
            let key: DecKey = (job.req.path.clone(), job.req.proxy, job.req.group);
            *st.busy.entry(key.clone()).or_insert(0) += 1;
            st.running.push((job.id, job.req.lane, job.cancel.clone()));
            let dec = st.idle.iter().position(|i| i.key == key).map(|p| st.idle.swap_remove(p).dec);
            let mut evicted = Vec::new();
            if dec.is_none() {
                st.open += 1;
                while st.open > s.cfg.max_decoders && !st.idle.is_empty() {
                    let lru = st.idle.iter().enumerate().min_by_key(|(_, i)| i.used).map(|(p, _)| p).unwrap();
                    evicted.push(st.idle.swap_remove(lru));
                    st.open -= 1;
                }
            }
            (job, dec, evicted)
        };
        evicted.clear();

        let key: DecKey = (job.req.path.clone(), job.req.proxy, job.req.group);
        let log = pool_log();
        let t0 = std::time::Instant::now();
        if log {
            eprintln!("pool: lane {} starts at {:.3} s on {} decoder (group {})", job.req.lane, job.req.time.secs(), if dec.is_some() { "an open" } else { "a new" }, job.req.group);
        }
        let dec = run_job(&s, &job, dec);
        if log {
            eprintln!("pool: lane {} done in {:.1} ms{}", job.req.lane, t0.elapsed().as_secs_f64() * 1000.0, if job.cancel.load(Ordering::Relaxed) { " (cancelled)" } else { "" });
        }

        let mut st = s.state.lock();
        if let Some(c) = st.busy.get_mut(&key) {
            *c -= 1;
            if *c == 0 {
                st.busy.remove(&key);
            }
        }
        st.running.retain(|(id, _, _)| *id != job.id);
        match dec {
            Some(dec) => {
                st.tick += 1;
                let used = st.tick;
                st.idle.push(Idle { key, dec, used });
            }
            None => st.open -= 1,
        }
        drop(st);
        // A job for this file may have been waiting on the decoder.
        s.cv.notify_all();
    }
}

/// Open a decoder for `req`, on the hardware only while a hardware slot is free.
fn open_pooled(s: &Shared, req: &FrameRequest) -> anyhow::Result<Pooled> {
    let mut opts = s.cfg.decoder.clone();
    opts.proxy = req.proxy;
    let mut slot = None;
    if opts.hw != HwDecode::Off {
        if s.hw_open.fetch_add(1, Ordering::Relaxed) < s.cfg.max_hw_decoders {
            slot = Some(s.hw_open.clone());
        } else {
            s.hw_open.fetch_sub(1, Ordering::Relaxed);
            opts.hw = HwDecode::Off;
        }
    }
    let mut p = Pooled { dec: VideoDecoder::open(&req.path, &opts).inspect_err(|_| {
        if slot.is_some() {
            s.hw_open.fetch_sub(1, Ordering::Relaxed);
        }
    })?, hw_slot: slot };
    p.refresh();
    Ok(p)
}

/// Decode one request. Returns the decoder to keep (None if it failed to open or broke).
fn run_job(s: &Shared, job: &Job, dec: Option<Pooled>) -> Option<Pooled> {
    let req = &job.req;
    if job.cancel.load(Ordering::Relaxed) {
        return dec;
    }
    // Another worker may have decoded it while this waited.
    if let Some(f) = s.cache.get_at(req.media, req.proxy, req.time) {
        let _ = job.reply.send(make_reply(job.id, req, Ok(f), true));
        return dec;
    }
    let mut pooled = match dec {
        Some(d) => d,
        None => match open_pooled(s, req) {
            Ok(p) => p,
            Err(e) => {
                let _ = job.reply.send(make_reply(job.id, req, Err(format!("{e:#}")), false));
                return None;
            }
        },
    };
    let out = decode_with(s, job, &mut pooled.dec);
    pooled.refresh();
    out.then_some(pooled)
}

/// Run the decode on `dec`. False when the decoder broke and should be closed.
fn decode_with(s: &Shared, job: &Job, dec: &mut VideoDecoder) -> bool {
    let req = &job.req;
    let (before, seeks) = (dec.stats().frames_decoded, dec.stats().seeks);
    let cancel = || job.cancel.load(Ordering::Relaxed);
    let result = match req.accuracy {
        Accuracy::Exact => dec.seek_to_cancellable(req.time, &cancel),
        Accuracy::Fast => dec.seek_fast(req.time).map(Some),
    };
    s.decoded.fetch_add(dec.stats().frames_decoded - before, Ordering::Relaxed);
    s.seeks.fetch_add(dec.stats().seeks - seeks, Ordering::Relaxed);
    match result {
        Ok(Some(f)) => {
            s.cache.insert(req.media, f.clone());
            if !job.cancel.load(Ordering::Relaxed) {
                let _ = job.reply.send(make_reply(job.id, req, Ok(f), false));
            }
            true
        }
        Ok(None) => true,
        Err(e) => {
            let _ = job.reply.send(make_reply(job.id, req, Err(format!("{e:#}")), false));
            false
        }
    }
}
