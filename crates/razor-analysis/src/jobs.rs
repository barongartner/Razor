//! The background job queue: every analysis, proxy and pre-render for every media item, with
//! status written back into `MediaItem.analysis` / `MediaItem.proxy`.
//!
//! - Two lanes. **Local** (audio analysis, color stats) runs on one background-priority thread
//!   here; it only decodes audio or a handful of frames. **Helper** (transcripts, proxies,
//!   scenes, stabilize, optical flow, subject) runs one job at a time on the render helper,
//!   and every helper job also holds `flock ~/razor-helper.lock` there, so export and other
//!   tools queue behind it instead of running the 4 GB box out of RAM.
//! - Jobs survive restarts: the queue lives in `<cache>/jobs.json`. A helper job keeps running
//!   on the helper when Razor quits; on the next start the queue re-attaches to its log and
//!   collects the outputs. Interrupted local jobs simply run again.
//! - Nothing here blocks the caller. `submit` and `cancel` return at once; progress arrives on
//!   `events()`; call `sync_project` (after events, after load, after undo/redo) to write the
//!   current state into the project. It's idempotent and never touches undo history: analysis
//!   is a cache, not an edit, so an undo must not throw a finished transcript away.
//! - Results are keyed by file (path, size, mtime), not by project media id, so the same clip
//!   imported into another project with the same cache folder reuses its analysis.

use crate::audio::{AudioReader, Flow};
use crate::formats::{self, FlowRender};
use crate::helper::{Helper, HelperConfig};
use crate::proxy::ProxySpec;
use crate::remote::{self, LogLine, RemoteJob};
use crate::{beats, color, loudness, silence, stabilize};
use anyhow::{Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender};
use razor_core::{AnalysisEntry, AnalysisKind, Item, JobStatus, MediaId, MediaItem, MediaKind, Project, Proxy, Rate, Time, TimeRange};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub type JobId = u64;

/// small.en: 3.2x realtime on the helper (1 minute of speech in 19 s plus 6 s model load,
/// 894 MB peak) and noticeably more accurate than base.en (8.9x realtime, 641 MB), which
/// misheard names and invented a word on the same test.
pub const DEFAULT_MODEL: &str = "small.en";

fn default_model() -> String {
    DEFAULT_MODEL.into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JobKind {
    /// faster-whisper on the helper. `model`: "small.en" (default) or "base.en" (3x faster).
    Transcript {
        #[serde(default = "default_model")]
        model: String,
    },
    Silences,
    Loudness,
    Beats,
    ColorStats,
    Scenes,
    Stabilize,
    Subject,
    Proxy,
    /// Motion-interpolated pre-render of a source range at `fps` (see `formats::FlowRender`).
    OpticalFlow { range: TimeRange, fps: Rate },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Lane {
    Local,
    Helper,
}

impl JobKind {
    pub fn transcript() -> JobKind {
        JobKind::Transcript { model: DEFAULT_MODEL.into() }
    }
    pub fn lane(&self) -> Lane {
        match self {
            JobKind::Silences | JobKind::Loudness | JobKind::Beats | JobKind::ColorStats => Lane::Local,
            _ => Lane::Helper,
        }
    }
    /// The `MediaItem.analysis` slot this job fills (None for proxies and flow renders).
    pub fn analysis_kind(&self) -> Option<AnalysisKind> {
        Some(match self {
            JobKind::Transcript { .. } => AnalysisKind::Transcript,
            JobKind::Silences => AnalysisKind::Silences,
            JobKind::Loudness => AnalysisKind::Loudness,
            JobKind::Beats => AnalysisKind::Beats,
            JobKind::ColorStats => AnalysisKind::ColorStats,
            JobKind::Scenes => AnalysisKind::Scenes,
            JobKind::Stabilize => AnalysisKind::Stabilize,
            JobKind::Subject => AnalysisKind::Subject,
            JobKind::Proxy | JobKind::OpticalFlow { .. } => return None,
        })
    }
    pub fn label(&self) -> &'static str {
        match self {
            JobKind::Transcript { .. } => "Transcript",
            JobKind::Silences => "Silences",
            JobKind::Loudness => "Loudness",
            JobKind::Beats => "Beats",
            JobKind::ColorStats => "Color stats",
            JobKind::Scenes => "Scene cuts",
            JobKind::Stabilize => "Stabilize",
            JobKind::Subject => "Subject track",
            JobKind::Proxy => "Proxy",
            JobKind::OpticalFlow { .. } => "Optical flow",
        }
    }
    /// Higher runs first. Things a person just asked for (stabilize, slow motion) jump the
    /// import queue; proxies come before the rest of the import work so playback gets smooth
    /// soonest.
    pub fn default_priority(&self) -> i32 {
        match self {
            JobKind::Stabilize | JobKind::OpticalFlow { .. } | JobKind::Subject => 80,
            JobKind::Proxy => 60,
            JobKind::Transcript { .. } => 50,
            JobKind::Silences | JobKind::Loudness | JobKind::Beats => 40,
            JobKind::Scenes | JobKind::ColorStats => 30,
        }
    }
    fn same_slot(&self, o: &JobKind) -> bool {
        match (self, o) {
            (JobKind::OpticalFlow { range: a, fps: f }, JobKind::OpticalFlow { range: b, fps: g }) => a == b && f == g,
            (JobKind::Transcript { .. }, JobKind::Transcript { .. }) => true,
            _ => std::mem::discriminant(self) == std::mem::discriminant(o),
        }
    }
    fn is_audio_pass(&self) -> bool {
        matches!(self, JobKind::Silences | JobKind::Loudness | JobKind::Beats)
    }
    /// Jobs that read the proxy on the helper when it exists, so they wait for a pending proxy.
    fn prefers_proxy(&self) -> bool {
        matches!(self, JobKind::Scenes | JobKind::Stabilize | JobKind::Subject | JobKind::ColorStats)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    /// On the helper, waiting for the shared lock (another heavy job is running).
    Waiting,
    Uploading,
    Running,
    Downloading,
    Done,
    Failed,
    Cancelled,
}

impl JobState {
    pub fn is_finished(self) -> bool {
        matches!(self, JobState::Done | JobState::Failed | JobState::Cancelled)
    }
    pub fn is_active(self) -> bool {
        !self.is_finished()
    }
    pub fn core(self) -> JobStatus {
        match self {
            JobState::Queued | JobState::Waiting => JobStatus::Pending,
            JobState::Uploading | JobState::Running | JobState::Downloading => JobStatus::Running,
            JobState::Done => JobStatus::Done,
            JobState::Failed | JobState::Cancelled => JobStatus::Failed,
        }
    }
}

/// What a job needs to know about its media, copied from the `MediaItem` at submit time so
/// workers never touch the project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaRef {
    pub id: MediaId,
    pub path: String,
    /// Cache key: hash of path, size and modified time.
    pub key: String,
    pub duration: f64,
    pub has_video: bool,
    pub has_audio: bool,
    pub audio_stream: Option<u32>,
    /// Upright display size.
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub transfer: String,
    pub still: bool,
    /// The video stream's probed info (tags, pixel format), for the proxy's color conversion.
    /// Jobs saved before this field read as untagged Rec.709.
    #[serde(default)]
    pub video: Option<razor_core::VideoInfo>,
}

fn fnv(s: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Stable cache key for a media file: changes when the file is replaced or edited.
pub fn media_key(path: &str) -> String {
    let meta = std::fs::metadata(path).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = meta.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    format!("{:016x}", fnv(format!("{}|{size}|{mtime}", path.to_lowercase().replace('/', "\\")).as_bytes()))
}

impl MediaRef {
    pub fn from_item(m: &MediaItem) -> MediaRef {
        let (w, h) = m.info.display_size().unwrap_or((0, 0));
        let v = m.info.video.as_ref();
        MediaRef {
            id: m.id,
            path: m.path.clone(),
            key: media_key(&m.path),
            duration: if m.info.duration >= Time::MAX { 0.0 } else { m.info.duration.secs() },
            has_video: m.info.has_video(),
            has_audio: m.info.has_audio(),
            audio_stream: m.info.audio.first().map(|a| a.stream_index),
            width: w,
            height: h,
            fps: v.map(|v| v.rate.fps()).unwrap_or(0.0),
            transfer: v.map(|v| v.color_transfer.clone()).unwrap_or_default(),
            still: m.info.kind == MediaKind::Image,
            video: v.cloned(),
        }
    }

    /// The source color space, as the editor reads it.
    pub fn color_space(&self) -> razor_colorspace::ColorSpace {
        self.video.as_ref().map(razor_colorspace::ColorSpace::from_video_info).unwrap_or(razor_colorspace::ColorSpace::REC709)
    }
    fn ext(&self) -> String {
        Path::new(&self.path).extension().and_then(|e| e.to_str()).unwrap_or("bin").to_ascii_lowercase()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: JobId,
    pub media: MediaRef,
    pub kind: JobKind,
    pub state: JobState,
    /// 0..1.
    pub progress: f32,
    /// One line for the UI ("uploading 120 of 300 MB", "waiting for the helper").
    pub message: String,
    pub output: Option<String>,
    pub error: Option<String>,
    pub priority: i32,
    /// Unix seconds.
    pub created: u64,
    pub finished: Option<u64>,
    /// Launched on the helper: after a restart, re-attach instead of starting again.
    #[serde(default)]
    pub remote_started: bool,
    /// Seconds of actual work (excludes queueing and waiting for the lock).
    #[serde(default)]
    pub elapsed: f64,
    /// Unique name of this job's folder on the helper. Job ids start at 1 in every cache
    /// folder, so the id alone would collide between projects sharing the helper.
    #[serde(default)]
    pub remote_tag: String,
}

impl Job {
    pub fn tag(&self) -> String {
        if self.remote_tag.is_empty() { self.id.to_string() } else { self.remote_tag.clone() }
    }
}

#[derive(Clone, Debug)]
pub enum JobEvent {
    /// A job changed state or progress. Carry the whole job so the UI needs no lookup.
    Changed(Job),
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    next_id: JobId,
    jobs: Vec<Job>,
}

struct Shared {
    cache: PathBuf,
    state: Mutex<State>,
    cv: Condvar,
    tx: Sender<JobEvent>,
    stops: Mutex<HashMap<JobId, Arc<AtomicBool>>>,
    cancelled: Mutex<std::collections::HashSet<JobId>>,
    shutting_down: AtomicBool,
    helper: Option<Helper>,
    helper_online: AtomicBool,
    spec: ProxySpec,
    last_emit: Mutex<HashMap<JobId, Instant>>,
    /// State changed since the last save; the saver thread writes jobs.json within 250 ms.
    dirty: AtomicBool,
}

pub struct JobQueue {
    shared: Arc<Shared>,
    rx: Receiver<JobEvent>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Lower the calling thread to background priority (CPU and disk), so analysis never makes
/// playback or the UI stutter.
fn background_priority() {
    #[cfg(windows)]
    {
        unsafe extern "system" {
            fn GetCurrentThread() -> isize;
            fn SetThreadPriority(thread: isize, priority: i32) -> i32;
        }
        // THREAD_MODE_BACKGROUND_BEGIN
        unsafe {
            SetThreadPriority(GetCurrentThread(), 0x0001_0000);
        }
    }
}

impl JobQueue {
    /// Open (or create) the queue for a cache folder and start its workers. `helper` None
    /// runs local jobs only; helper jobs then wait in the queue.
    pub fn open(cache_dir: impl Into<PathBuf>, helper: Option<HelperConfig>) -> Result<JobQueue> {
        let cache = cache_dir.into();
        std::fs::create_dir_all(&cache)?;
        let mut state: State = match std::fs::read_to_string(cache.join("jobs.json")) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
            Err(_) => State::default(),
        };
        if state.next_id == 0 {
            state.next_id = 1;
        }
        // Interrupted work: local jobs start over; helper jobs that never launched start over;
        // launched helper jobs get re-attached by the helper worker.
        for j in state.jobs.iter_mut() {
            if j.state.is_active() && !(j.kind.lane() == Lane::Helper && j.remote_started) {
                j.state = JobState::Queued;
                j.progress = 0.0;
                j.message.clear();
            }
        }
        let (tx, rx) = crossbeam_channel::unbounded();
        let shared = Arc::new(Shared {
            cache,
            state: Mutex::new(state),
            cv: Condvar::new(),
            tx,
            stops: Mutex::new(HashMap::new()),
            cancelled: Mutex::new(Default::default()),
            shutting_down: AtomicBool::new(false),
            helper: helper.map(Helper::new),
            helper_online: AtomicBool::new(false),
            spec: ProxySpec::default(),
            last_emit: Mutex::new(HashMap::new()),
            dirty: AtomicBool::new(false),
        });
        shared.save();
        let mut threads = Vec::new();
        {
            let s = shared.clone();
            threads.push(std::thread::Builder::new().name("razor-analysis-local".into()).spawn(move || local_worker(s))?);
        }
        {
            // jobs.json is written here, never on the caller's thread: importing a hundred
            // clips submits hundreds of jobs and the UI must not stall on disk writes.
            let s = shared.clone();
            threads.push(
                std::thread::Builder::new()
                    .name("razor-analysis-save".into())
                    .spawn(move || {
                        while !s.shutting_down.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(250));
                            if s.dirty.swap(false, Ordering::Relaxed) {
                                s.save();
                            }
                        }
                    })?,
            );
        }
        if shared.helper.is_some() {
            let s = shared.clone();
            threads.push(std::thread::Builder::new().name("razor-analysis-helper".into()).spawn(move || helper_worker(s))?);
        }
        Ok(JobQueue { shared, rx, threads: Mutex::new(threads) })
    }

    pub fn cache_dir(&self) -> &Path {
        &self.shared.cache
    }

    /// Queue `kind` for a media item. Returns the existing job when the same work is already
    /// queued or running, and the finished job when its result is already on disk (call
    /// `rerun` to force a fresh one).
    pub fn submit(&self, media: &MediaItem, kind: JobKind) -> JobId {
        let p = kind.default_priority();
        self.submit_ref(MediaRef::from_item(media), kind, p, false)
    }

    /// Queue again even when a result exists (another Whisper model, new stabilize settings).
    pub fn rerun(&self, media: &MediaItem, kind: JobKind) -> JobId {
        let p = kind.default_priority();
        self.submit_ref(MediaRef::from_item(media), kind, p, true)
    }

    pub fn submit_ref(&self, media: MediaRef, kind: JobKind, priority: i32, force: bool) -> JobId {
        let mut st = self.shared.state.lock().unwrap();
        let same = |j: &&Job| j.media.key == media.key && j.kind.same_slot(&kind);
        if let Some(j) = st.jobs.iter().rev().filter(same).find(|j| j.state.is_active() && (!force || j.kind == kind)) {
            return j.id;
        }
        if !force {
            if let Some(j) = st.jobs.iter().rev().filter(same).find(|j| j.state == JobState::Done && j.kind == kind) {
                if j.output.as_ref().map(|o| Path::new(o).exists()).unwrap_or(false) {
                    return j.id;
                }
            }
        }
        let id = st.next_id;
        st.next_id += 1;
        let job = Job {
            id,
            media,
            kind,
            state: JobState::Queued,
            progress: 0.0,
            message: String::new(),
            output: None,
            error: None,
            priority,
            created: now(),
            finished: None,
            remote_started: false,
            elapsed: 0.0,
            remote_tag: {
                let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
                let seed = format!("{}|{nanos}|{}", self.shared.cache.display(), std::process::id());
                format!("{:012x}-{id}", fnv(seed.as_bytes()) & 0xffff_ffff_ffff)
            },
        };
        st.jobs.push(job.clone());
        drop(st);
        self.shared.dirty.store(true, Ordering::Relaxed);
        let _ = self.shared.tx.send(JobEvent::Changed(job));
        self.shared.cv.notify_all();
        id
    }

    /// The standard set for a freshly imported item: audio analysis and a transcript when it
    /// has sound; a proxy (when the format needs one), scene cuts and color stats when it has
    /// picture.
    pub fn submit_import(&self, media: &MediaItem) -> Vec<JobId> {
        let mut out = Vec::new();
        if media.info.has_audio() {
            for k in [JobKind::Silences, JobKind::Loudness, JobKind::Beats, JobKind::transcript()] {
                out.push(self.submit(media, k));
            }
        }
        if media.info.has_video() && media.info.kind == MediaKind::Video {
            if ProxySpec::needed(&media.info) {
                out.push(self.submit(media, JobKind::Proxy));
            }
            out.push(self.submit(media, JobKind::Scenes));
        }
        if media.info.has_video() {
            out.push(self.submit(media, JobKind::ColorStats));
        }
        out
    }

    /// Slow-motion pre-render for an item whose speed uses `FrameBlend::OpticalFlow`.
    pub fn submit_flow(&self, media: &MediaItem, item: &Item, seq_rate: Rate) -> Option<JobId> {
        let (range, fps) = flow_request(item, seq_rate, media.info.duration)?;
        Some(self.submit(media, JobKind::OpticalFlow { range, fps }))
    }

    pub fn cancel(&self, id: JobId) {
        let mut st = self.shared.state.lock().unwrap();
        let Some(j) = st.jobs.iter_mut().find(|j| j.id == id) else { return };
        if j.state.is_finished() {
            return;
        }
        self.shared.cancelled.lock().unwrap().insert(id);
        if j.state == JobState::Queued && !j.remote_started {
            j.state = JobState::Cancelled;
            j.error = Some("cancelled".into());
            j.finished = Some(now());
            let job = j.clone();
            drop(st);
            self.shared.dirty.store(true, Ordering::Relaxed);
            let _ = self.shared.tx.send(JobEvent::Changed(job));
        } else {
            drop(st);
            if let Some(f) = self.shared.stops.lock().unwrap().get(&id) {
                f.store(true, Ordering::Relaxed);
            }
        }
        self.shared.cv.notify_all();
    }

    /// Cancel everything queued or running for a media item (it was removed from the bin).
    pub fn cancel_media(&self, media: MediaId) {
        let ids: Vec<JobId> = self.jobs().iter().filter(|j| j.media.id == media && j.state.is_active()).map(|j| j.id).collect();
        for id in ids {
            self.cancel(id);
        }
    }

    /// Snapshot of every job (oldest first).
    pub fn jobs(&self) -> Vec<Job> {
        self.shared.state.lock().unwrap().jobs.clone()
    }
    /// True if any job matches, without copying the list (the UI asks this every frame).
    pub fn any(&self, f: impl Fn(&Job) -> bool) -> bool {
        self.shared.state.lock().unwrap().jobs.iter().any(f)
    }
    pub fn job(&self, id: JobId) -> Option<Job> {
        self.shared.state.lock().unwrap().jobs.iter().find(|j| j.id == id).cloned()
    }

    /// Job updates. One consumer (the UI thread) should drain this each frame with `try_iter`.
    pub fn events(&self) -> Receiver<JobEvent> {
        self.rx.clone()
    }

    /// Was the helper reachable last time the helper worker looked?
    pub fn helper_online(&self) -> bool {
        self.shared.helper_online.load(Ordering::Relaxed)
    }

    /// Block until no job is queued or running (tests and the command-line tool). False on
    /// timeout.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let t0 = Instant::now();
        loop {
            if self.shared.state.lock().unwrap().jobs.iter().all(|j| j.state.is_finished()) {
                return true;
            }
            if t0.elapsed() > timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Wait for one job to finish and return it.
    pub fn wait(&self, id: JobId, timeout: Duration) -> Option<Job> {
        let t0 = Instant::now();
        loop {
            let j = self.job(id)?;
            if j.state.is_finished() || t0.elapsed() > timeout {
                return Some(j);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Write every job's current state into the project's media items: `analysis[kind]` and
    /// `proxy`. Matches media by file path, so it works for any project sharing this cache.
    /// A finished result stays visible while a re-run of the same kind is queued or after a
    /// re-run fails. Returns true when anything changed.
    pub fn sync_project(&self, project: &mut Project) -> bool {
        let st = self.shared.state.lock().unwrap();
        let mut by_path: HashMap<String, Vec<&Job>> = HashMap::new();
        for j in &st.jobs {
            by_path.entry(j.media.path.to_lowercase()).or_default().push(j);
        }
        let mut changed = false;
        for m in project.media.iter_mut() {
            let Some(jobs) = by_path.get(&m.path.to_lowercase()) else { continue };
            let kinds = [
                AnalysisKind::Transcript,
                AnalysisKind::Silences,
                AnalysisKind::Loudness,
                AnalysisKind::Beats,
                AnalysisKind::ColorStats,
                AnalysisKind::Scenes,
                AnalysisKind::Stabilize,
                AnalysisKind::Subject,
            ];
            for kind in kinds {
                let pick = pick_job(jobs.iter().copied().filter(|j| j.kind.analysis_kind() == Some(kind)));
                let Some(j) = pick else { continue };
                let entry = AnalysisEntry { path: j.output.clone().unwrap_or_default(), status: j.state.core(), error: j.error.clone() };
                if m.analysis.get(&kind) != Some(&entry) {
                    m.analysis.insert(kind, entry);
                    changed = true;
                }
            }
            if let Some(j) = pick_job(jobs.iter().copied().filter(|j| j.kind == JobKind::Proxy)) {
                let (w, h) = self.shared.spec.size(j.media.width, j.media.height);
                let p = Proxy { path: j.output.clone().unwrap_or_default(), width: w, height: h, status: j.state.core() };
                if m.proxy.as_ref() != Some(&p) {
                    m.proxy = Some(p);
                    changed = true;
                }
            }
        }
        changed
    }

    /// The finished optical-flow render for this media covering `range` at `fps`, if any.
    pub fn flow_render(&self, media_path: &str, range: TimeRange, fps: Rate) -> Option<FlowRender> {
        let st = self.shared.state.lock().unwrap();
        st.jobs
            .iter()
            .rev()
            .filter(|j| j.state == JobState::Done && j.media.path.eq_ignore_ascii_case(media_path))
            .find_map(|j| match &j.kind {
                JobKind::OpticalFlow { range: r, fps: f } if *f == fps && r.start <= range.start && r.end >= range.end => {
                    let out = j.output.clone()?;
                    let (w, h) = flow_size(j.media.width, j.media.height);
                    Path::new(&out).exists().then(|| FlowRender { range: *r, fps: *f, path: out, width: w, height: h })
                }
                _ => None,
            })
    }

    /// Stop the workers. Helper jobs keep running on the helper and are picked up again next
    /// time the queue opens; local jobs start over.
    pub fn shutdown(&self) {
        self.shared.shutting_down.store(true, Ordering::Relaxed);
        for f in self.shared.stops.lock().unwrap().values() {
            f.store(true, Ordering::Relaxed);
        }
        self.shared.cv.notify_all();
        for t in self.threads.lock().unwrap().drain(..) {
            let _ = t.join();
        }
        self.shared.save();
    }
}

impl Drop for JobQueue {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The job whose result the project should show: the newest finished one with its output
/// still on disk, else the newest job.
fn pick_job<'a>(jobs: impl Iterator<Item = &'a Job>) -> Option<&'a Job> {
    let v: Vec<&Job> = jobs.collect();
    v.iter()
        .rev()
        .find(|j| j.state == JobState::Done && j.output.as_ref().map(|o| Path::new(o).exists()).unwrap_or(false))
        .or_else(|| v.last())
        .copied()
}

/// Upright size of a flow render (same cap as the helper command: 1920 on the long side).
fn flow_size(w: u32, h: u32) -> (u32, u32) {
    let k = (1920.0 / w.max(h).max(1) as f64).min(1.0);
    let e = |x: u32| ((x as f64 * k / 2.0).round() as u32 * 2).max(2);
    (e(w), e(h))
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// What an optical-flow item needs rendered: the source range it plays (plus 2 frames of
/// handle each side) and the frame rate that puts a rendered frame on every timeline frame
/// (sequence rate divided by the speed). None for normal or faster-than-normal speed, or
/// items that aren't media clips.
pub fn flow_request(item: &Item, seq_rate: Rate, media_duration: Time) -> Option<(TimeRange, Rate)> {
    let speed = item.speed()?;
    let rate = speed.rate.abs();
    if !(rate > 0.0 && rate < 1.0) || !speed.remap.is_empty() {
        return None;
    }
    let source_in = item.source_in()?;
    let span = item.source_span();
    let handle = Time::from_frames(2, seq_rate).scale(rate.max(0.5));
    let start = (source_in - handle).max(Time::ZERO);
    let end = (source_in + span + handle).min(if media_duration >= Time::MAX { Time::MAX } else { media_duration });
    // fps = seq / rate, as an exact fraction.
    let num = seq_rate.num as u64 * 10_000;
    let den = (seq_rate.den as f64 * rate * 10_000.0).round() as u64;
    let g = gcd(num, den).max(1);
    Some((TimeRange::new(start, end), Rate::new((num / g) as u32, (den / g) as u32)))
}

impl Shared {
    /// Write jobs.json. Only the serializing holds the state lock: the UI thread takes that
    /// lock too (syncing results into the project, the transcript panel), so the disk write
    /// happens after it's released.
    fn save(&self) {
        let st = self.state.lock().unwrap();
        // Keep the newest 2000 finished jobs; drop older history.
        let path = self.cache.join("jobs.json");
        let tmp = self.cache.join("jobs.json.tmp");
        let finished = st.jobs.iter().filter(|j| j.state.is_finished()).count();
        let s = if finished > 2000 {
            let mut skip = finished - 2000;
            let jobs: Vec<&Job> = st
                .jobs
                .iter()
                .filter(|j| {
                    if j.state.is_finished() && skip > 0 && !(j.state == JobState::Done) {
                        skip -= 1;
                        return false;
                    }
                    true
                })
                .collect();
            serde_json::to_string(&serde_json::json!({"next_id": st.next_id, "jobs": jobs}))
        } else {
            serde_json::to_string(&*st)
        };
        drop(st);
        if let Ok(s) = s {
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    fn update(&self, id: JobId, persist: bool, f: impl FnOnce(&mut Job)) -> Option<Job> {
        let job = {
            let mut st = self.state.lock().unwrap();
            let j = st.jobs.iter_mut().find(|j| j.id == id)?;
            f(j);
            j.clone()
        };
        if persist {
            self.dirty.store(true, Ordering::Relaxed);
        }
        let _ = self.tx.send(JobEvent::Changed(job.clone()));
        Some(job)
    }

    /// Progress update, throttled to 4 events a second per job.
    fn progress(&self, id: JobId, p: f32, msg: Option<String>) {
        {
            let mut le = self.last_emit.lock().unwrap();
            let t = le.entry(id).or_insert_with(|| Instant::now() - Duration::from_secs(1));
            if t.elapsed() < Duration::from_millis(250) && p < 1.0 {
                // Still record the value, just don't emit.
                let mut st = self.state.lock().unwrap();
                if let Some(j) = st.jobs.iter_mut().find(|j| j.id == id) {
                    j.progress = p;
                    if let Some(m) = msg {
                        j.message = m;
                    }
                }
                return;
            }
            *t = Instant::now();
        }
        self.update(id, false, |j| {
            j.progress = p.clamp(0.0, 1.0);
            if let Some(m) = msg {
                j.message = m;
            }
        });
    }

    fn finish(&self, id: JobId, res: Result<(String, f64)>) {
        let user_cancel = self.cancelled.lock().unwrap().remove(&id);
        self.stops.lock().unwrap().remove(&id);
        self.last_emit.lock().unwrap().remove(&id);
        self.update(id, true, |j| {
            j.finished = Some(now());
            match res {
                Ok((out, elapsed)) => {
                    j.state = JobState::Done;
                    j.progress = 1.0;
                    j.output = Some(out);
                    j.error = None;
                    j.message.clear();
                    j.elapsed = elapsed;
                }
                Err(e) => {
                    let cancelled = user_cancel || e.to_string() == "cancelled";
                    j.state = if cancelled { JobState::Cancelled } else { JobState::Failed };
                    j.error = Some(if cancelled { "cancelled".into() } else { format!("{e:#}") });
                    j.message.clear();
                }
            }
        });
        self.cv.notify_all();
    }

    fn stop_flag(&self, id: JobId) -> Arc<AtomicBool> {
        self.stops.lock().unwrap().entry(id).or_insert_with(|| Arc::new(AtomicBool::new(false))).clone()
    }

    fn analysis_dir(&self, key: &str) -> PathBuf {
        self.cache.join("analysis").join(key)
    }

    fn result_path(&self, job: &Job) -> PathBuf {
        let d = self.analysis_dir(&job.media.key);
        match &job.kind {
            JobKind::Transcript { .. } => d.join("transcript.json"),
            JobKind::Silences => d.join("silences.json"),
            JobKind::Loudness => d.join("loudness.json"),
            JobKind::Beats => d.join("beats.json"),
            JobKind::ColorStats => d.join("color_stats.json"),
            JobKind::Scenes => d.join("scenes.json"),
            JobKind::Stabilize => d.join("stabilize.json"),
            JobKind::Subject => d.join("subject.json"),
            JobKind::Proxy => d.join("proxy.mp4"),
            JobKind::OpticalFlow { range, fps } => d.join("flow").join(format!("{}_{}_{}x{}.mp4", range.start.0, range.end.0, fps.num, fps.den)),
        }
    }

    /// A finished local proxy for this media, if any.
    fn local_proxy(&self, key: &str) -> Option<PathBuf> {
        let st = self.state.lock().unwrap();
        st.jobs
            .iter()
            .rev()
            .find(|j| j.media.key == key && j.kind == JobKind::Proxy && j.state == JobState::Done)
            .and_then(|j| j.output.clone())
            .map(PathBuf::from)
            .filter(|p| p.exists())
    }

    /// Next runnable job in a lane: highest priority, then oldest. Jobs that prefer the proxy
    /// wait while a proxy for the same media is still queued or running.
    fn next_job(&self, lane: Lane) -> Option<Job> {
        let st = self.state.lock().unwrap();
        let proxy_pending = |key: &str| st.jobs.iter().any(|j| j.media.key == key && j.kind == JobKind::Proxy && j.state.is_active());
        st.jobs
            .iter()
            .filter(|j| j.state == JobState::Queued && j.kind.lane() == lane)
            .filter(|j| !(j.kind.prefers_proxy() && proxy_pending(&j.media.key)))
            .max_by(|a, b| a.priority.cmp(&b.priority).then(b.id.cmp(&a.id)))
            .cloned()
    }
}

// -------------------------------------------------------------------------------------------
// Local lane

fn local_worker(s: Arc<Shared>) {
    background_priority();
    loop {
        if s.shutting_down.load(Ordering::Relaxed) {
            return;
        }
        let Some(job) = s.next_job(Lane::Local) else {
            let st = s.state.lock().unwrap();
            let _ = s.cv.wait_timeout(st, Duration::from_millis(1000));
            continue;
        };
        if job.kind.is_audio_pass() {
            run_audio_batch(&s, job);
        } else {
            let stop = s.stop_flag(job.id);
            s.update(job.id, true, |j| {
                j.state = JobState::Running;
                j.message = "measuring".into();
            });
            let t0 = Instant::now();
            let res = run_local(&s, &job, &stop).map(|o| (o, t0.elapsed().as_secs_f64()));
            if s.shutting_down.load(Ordering::Relaxed) && res.is_err() {
                s.update(job.id, true, |j| {
                    j.state = JobState::Queued;
                    j.progress = 0.0;
                });
                return;
            }
            s.finish(job.id, res);
        }
    }
}

fn run_local(s: &Shared, job: &Job, stop: &AtomicBool) -> Result<String> {
    match job.kind {
        JobKind::ColorStats => {
            let input = s.local_proxy(&job.media.key).unwrap_or_else(|| PathBuf::from(&job.media.path));
            let stats = color::color_stats(&input, Some(stop))?;
            let out = s.result_path(job);
            formats::save(&out, &stats)?;
            Ok(out.to_string_lossy().into_owned())
        }
        _ => bail!("not a local job"),
    }
}

/// Silences, loudness and beats for one media item share one decode of its audio.
fn run_audio_batch(s: &Arc<Shared>, first: Job) {
    let batch: Vec<Job> = {
        let st = s.state.lock().unwrap();
        st.jobs.iter().filter(|j| j.state == JobState::Queued && j.media.key == first.media.key && j.kind.is_audio_pass()).cloned().collect()
    };
    let stops: Vec<Arc<AtomicBool>> = batch.iter().map(|j| s.stop_flag(j.id)).collect();
    for j in &batch {
        s.update(j.id, true, |j| {
            j.state = JobState::Running;
            j.message = "reading audio".into();
        });
    }
    let all_stopped = AtomicBool::new(false);
    let t0 = Instant::now();
    let res = (|| -> Result<(Option<formats::Silences>, Option<formats::Loudness>, Option<formats::Beats>)> {
        let mut r = AudioReader::open(&first.media.path, first.media.audio_stream, None, 0)?;
        let (rate, ch) = (r.rate(), r.channels());
        let want = |k: &JobKind| batch.iter().any(|j| &j.kind == k);
        let mut lv = want(&JobKind::Silences).then(|| silence::LevelMeter::new(rate, ch));
        let mut ld = want(&JobKind::Loudness).then(|| loudness::LoudnessMeter::new(rate, ch));
        let mut bt = want(&JobKind::Beats).then(|| beats::OnsetDetector::new(rate, ch));
        let total = (r.duration.max(0.1) * rate as f64) as u64;
        let mut done = 0u64;
        let mut last = Instant::now();
        r.run(Some(&all_stopped), |chunk| {
            if let Some(m) = &mut lv {
                m.push(chunk);
            }
            if let Some(m) = &mut ld {
                m.push(chunk);
            }
            if let Some(m) = &mut bt {
                m.push(chunk);
            }
            done += (chunk.len() / ch as usize) as u64;
            if last.elapsed() > Duration::from_millis(250) {
                last = Instant::now();
                if stops.iter().all(|f| f.load(Ordering::Relaxed)) {
                    all_stopped.store(true, Ordering::Relaxed);
                }
                let p = (done as f64 / total as f64).min(0.99) as f32;
                for j in &batch {
                    s.progress(j.id, p, None);
                }
            }
            Flow::Continue
        })?;
        Ok((
            lv.map(|m| m.finish(None, silence::DEFAULT_MIN_DURATION)),
            ld.map(|m| m.finish()),
            bt.map(|m| m.finish()),
        ))
    })();
    let elapsed = t0.elapsed().as_secs_f64();
    if s.shutting_down.load(Ordering::Relaxed) && res.is_err() {
        for j in &batch {
            s.update(j.id, true, |j| {
                j.state = JobState::Queued;
                j.progress = 0.0;
            });
        }
        return;
    }
    match res {
        Ok((sil, lou, bea)) => {
            for (j, stop) in batch.iter().zip(&stops) {
                if stop.load(Ordering::Relaxed) {
                    s.finish(j.id, Err(anyhow!("cancelled")));
                    continue;
                }
                let out = s.result_path(j);
                let saved = match j.kind {
                    JobKind::Silences => sil.as_ref().map(|v| formats::save(&out, v)),
                    JobKind::Loudness => lou.as_ref().map(|v| formats::save(&out, v)),
                    JobKind::Beats => bea.as_ref().map(|v| formats::save(&out, v)),
                    _ => None,
                };
                let r = match saved {
                    Some(Ok(())) => Ok((out.to_string_lossy().into_owned(), elapsed)),
                    Some(Err(e)) => Err(e),
                    None => Err(anyhow!("no result")),
                };
                s.finish(j.id, r);
            }
        }
        Err(e) => {
            let msg = format!("{e:#}");
            for j in &batch {
                s.finish(j.id, Err(anyhow!("{msg}")));
            }
        }
    }
}

// -------------------------------------------------------------------------------------------
// Helper lane

fn helper_worker(s: Arc<Shared>) {
    let helper = s.helper.clone().unwrap();
    let mut scripts_ok = false;
    let mut reattached = false;
    loop {
        if s.shutting_down.load(Ordering::Relaxed) {
            return;
        }
        // Launched jobs from an earlier session first.
        let resume: Option<Job> = if reattached {
            None
        } else {
            let st = s.state.lock().unwrap();
            st.jobs.iter().find(|j| j.state.is_active() && j.remote_started && j.kind.lane() == Lane::Helper).cloned()
        };
        let job = match resume {
            Some(j) => Some(j),
            None => {
                reattached = true;
                s.next_job(Lane::Helper)
            }
        };
        let Some(job) = job else {
            let st = s.state.lock().unwrap();
            let _ = s.cv.wait_timeout(st, Duration::from_millis(1000));
            continue;
        };
        if !helper.ping() {
            s.helper_online.store(false, Ordering::Relaxed);
            s.update(job.id, false, |j| j.message = "helper offline, retrying".into());
            // Wait 30 s (wakes early on shutdown or new work).
            let t0 = Instant::now();
            while t0.elapsed() < Duration::from_secs(30) && !s.shutting_down.load(Ordering::Relaxed) {
                let st = s.state.lock().unwrap();
                let _ = s.cv.wait_timeout(st, Duration::from_millis(500));
            }
            continue;
        }
        s.helper_online.store(true, Ordering::Relaxed);
        if !scripts_ok {
            scripts_ok = upload_scripts(&helper).is_ok();
        }
        let stop = s.stop_flag(job.id);
        let res = run_helper_job(&s, &helper, &job, &stop);
        if s.shutting_down.load(Ordering::Relaxed) && res.is_err() {
            // Leave a launched job running on the helper; re-attach next session.
            if !s.state.lock().unwrap().jobs.iter().any(|j| j.id == job.id && j.remote_started) {
                s.update(job.id, true, |j| {
                    j.state = JobState::Queued;
                    j.progress = 0.0;
                });
            }
            return;
        }
        s.finish(job.id, res);
        reattached = false;
    }
}

/// Put a proxy LUT on the helper once (`luts/<hash>.cube`, named by its contents) and return
/// its path from the helper home.
fn upload_lut(h: &Helper, cube: &str) -> Result<String> {
    let path = format!("{}/{:016x}.cube", remote::lut_dir(), fnv(cube.as_bytes()));
    if h.remote_size(&path)? != Some(cube.len() as u64) {
        let tmp = format!("{path}.part");
        h.run_with_input(&format!("mkdir -p {} && cat > {} && mv {} {}", remote::lut_dir(), crate::helper::sq(&tmp), crate::helper::sq(&tmp), crate::helper::sq(&path)), cube.as_bytes())?;
    }
    Ok(path)
}

fn upload_scripts(h: &Helper) -> Result<()> {
    for (name, body) in remote::SCRIPTS {
        // A Windows checkout may have given the scripts CRLF endings.
        let body = body.replace("\r\n", "\n");
        h.run_with_input(&format!("mkdir -p {r}/bin && cat > {r}/bin/{name}", r = remote::ROOT), body.as_bytes())?;
    }
    Ok(())
}

fn mb(b: u64) -> String {
    format!("{:.0}", b as f64 / 1_048_576.0)
}

/// Make sure the media file is in the helper's media cache; returns its remote path.
fn ensure_uploaded(s: &Shared, h: &Helper, job: &Job, stop: &AtomicBool) -> Result<String> {
    let remote = format!("{}/{}.{}", remote::media_dir(), job.media.key, job.media.ext());
    let local = PathBuf::from(&job.media.path);
    let size = std::fs::metadata(&local).map_err(|e| anyhow!("{}: {e}", local.display()))?.len();
    if h.remote_size(&remote)? == Some(size) {
        let _ = h.run(&format!("touch {}", crate::helper::sq(&remote)));
        return Ok(remote);
    }
    s.update(job.id, false, |j| {
        j.state = JobState::Uploading;
        j.message = format!("uploading {} MB", mb(size));
    });
    let mut last = Instant::now();
    h.upload(&local, &remote, stop, |sent, total| {
        if last.elapsed() > Duration::from_millis(250) {
            last = Instant::now();
            s.progress(job.id, (sent as f64 / total.max(1) as f64 * 0.15) as f32, Some(format!("uploading {} of {} MB", mb(sent), mb(total))));
        }
    })?;
    Ok(remote)
}

fn run_helper_job(s: &Shared, h: &Helper, job: &Job, stop: &AtomicBool) -> Result<(String, f64)> {
    let id = job.id;
    let lock = h.cfg.lock.clone();
    if !job.remote_started {
        // Prepare inputs and launch.
        let rj: RemoteJob = match &job.kind {
            JobKind::Transcript { model } => {
                s.update(id, false, |j| {
                    j.state = JobState::Uploading;
                    j.message = "extracting audio".into();
                });
                let tmp = s.cache.join("tmp");
                std::fs::create_dir_all(&tmp)?;
                let wav = tmp.join(format!("job-{id}.wav"));
                let res = crate::audio::extract_speech_wav(&job.media.path, job.media.audio_stream, &wav, Some(stop));
                let up = res.and_then(|_| {
                    let mut last = Instant::now();
                    h.upload(&wav, &format!("{}/speech.wav", remote::job_dir(&job.tag())), stop, |sent, total| {
                        if last.elapsed() > Duration::from_millis(250) {
                            last = Instant::now();
                            s.progress(id, (sent as f64 / total.max(1) as f64 * 0.05) as f32, Some(format!("uploading audio {} MB", mb(total))));
                        }
                    })
                });
                let _ = std::fs::remove_file(&wav);
                up?;
                remote::transcript_job(model, job.media.duration)
            }
            JobKind::Proxy => {
                let input = ensure_uploaded(s, h, job, stop)?;
                let color = job.media.color_space();
                let lut = ProxySpec::lut(&color).map(|cube| upload_lut(h, &cube)).transpose()?;
                remote::proxy_job(&input, &s.spec, &job.media, lut.as_deref())
            }
            JobKind::Scenes | JobKind::Stabilize | JobKind::Subject => {
                let proxy = format!("{}/{}.proxy.mp4", remote::media_dir(), job.media.key);
                let input = if h.remote_size(&proxy)?.is_some() { proxy } else { ensure_uploaded(s, h, job, stop)? };
                match job.kind {
                    JobKind::Scenes => remote::scenes_job(&input, job.media.duration),
                    JobKind::Stabilize => remote::stabilize_job(&input, job.media.duration),
                    _ => remote::subject_job(&input, job.media.duration),
                }
            }
            JobKind::OpticalFlow { range, fps } => {
                let input = ensure_uploaded(s, h, job, stop)?;
                remote::flow_job(&input, range.start.secs(), range.duration().secs(), *fps)
            }
            _ => bail!("not a helper job"),
        };
        let script = remote::run_script(id, &format!("{} of {}", job.kind.label(), job.media.path.replace(['\n', '\r'], " ")), &lock, &rj);
        h.run_with_input(&remote::start_command(&job.tag()), script.as_bytes())?;
        s.update(id, true, |j| {
            j.remote_started = true;
            j.state = JobState::Waiting;
            j.message = "waiting for the helper".into();
        });
    }
    // Follow the log until the job ends; reconnect if the network drops.
    let expect = match &job.kind {
        JobKind::OpticalFlow { range, .. } => range.duration().secs(),
        _ => job.media.duration,
    };
    let stages = 1u32;
    let mut stage = 0u32;
    let mut exit: Option<i32> = None;
    let mut errors: Vec<String> = Vec::new();
    let mut started: Option<Instant> = None;
    let mut tries = 0;
    let base = match job.kind {
        JobKind::Transcript { .. } => 0.05,
        JobKind::Proxy | JobKind::OpticalFlow { .. } => 0.15,
        _ => 0.0,
    };
    loop {
        let r = h.stream(&remote::attach_command(&job.tag()), stop, |line| match remote::parse_log_line(line) {
            LogLine::Waiting => {
                s.update(id, false, |j| {
                    j.state = JobState::Waiting;
                    j.message = "waiting for the helper".into();
                });
            }
            LogLine::Running => {
                started.get_or_insert_with(Instant::now);
                s.update(id, false, |j| {
                    j.state = JobState::Running;
                    j.message = "running on the helper".into();
                });
            }
            LogLine::Stage(a, _) => stage = a,
            LogLine::Progress(p) => s.progress(id, (base + (1.0 - base) * (stage as f64 + p) / stages as f64).min(0.99) as f32, None),
            LogLine::OutTime(t) if expect > 0.0 => {
                let p = (t / expect).clamp(0.0, 1.0);
                s.progress(id, (base + (1.0 - base) * (stage as f64 + p) / stages as f64).min(0.99) as f32, None)
            }
            LogLine::Info(m) => s.update(id, false, |j| j.message = m.clone()).map(|_| ()).unwrap_or(()),
            LogLine::Error(m) => errors.push(m),
            LogLine::Exit(c) => exit = Some(c),
            LogLine::Gone => errors.push("the job folder vanished from the helper".into()),
            LogLine::Died => errors.push("the job died on the helper (rebooted?)".into()),
            LogLine::Other(l) => {
                // FFmpeg and Python errors land here; keep the last few for the message.
                if !l.is_empty() && !l.contains('=') {
                    errors.push(l);
                    if errors.len() > 6 {
                        errors.remove(0);
                    }
                }
            }
            _ => {}
        });
        match r {
            Ok(_) if exit.is_some() => break,
            Ok(_) if !errors.is_empty() && errors.iter().any(|e| e.contains("vanished") || e.contains("died")) => {
                bail!("{}", errors.join("; "))
            }
            Err(e) if e.to_string() == "cancelled" => {
                if !s.shutting_down.load(Ordering::Relaxed) {
                    let _ = h.run(&remote::kill_command(&job.tag()));
                    let _ = h.run(&remote::cleanup_command(&job.tag()));
                }
                bail!("cancelled");
            }
            _ => {
                tries += 1;
                if tries > 100 {
                    bail!("lost the helper while following the job");
                }
                s.update(id, false, |j| j.message = "reconnecting to the helper".into());
                std::thread::sleep(Duration::from_secs(3));
            }
        }
    }
    let code = exit.unwrap_or(-1);
    if code != 0 {
        let _ = h.run(&remote::cleanup_command(&job.tag()));
        bail!("helper job exited {code}: {}", errors.join("; "));
    }
    let elapsed = started.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
    s.update(id, false, |j| {
        j.state = JobState::Downloading;
        j.message = "copying results".into();
    });
    let out = collect_outputs(s, h, job, stop)?;
    let _ = h.run(&remote::cleanup_command(&job.tag()));
    let _ = h.run(&remote::prune_command(remote::MEDIA_CACHE_BYTES));
    Ok((out, elapsed))
}

/// Bring a finished job's outputs home and turn them into the result file.
fn collect_outputs(s: &Shared, h: &Helper, job: &Job, stop: &AtomicBool) -> Result<String> {
    let id = job.id;
    let jd = remote::job_dir(&job.tag());
    let final_path = s.result_path(job);
    if let Some(d) = final_path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = s.cache.join("tmp").join(format!("job-{id}"));
    std::fs::create_dir_all(&tmp)?;
    let get = |name: &str| -> Result<PathBuf> {
        let local = tmp.join(name);
        let mut last = Instant::now();
        h.download(&format!("{jd}/{name}"), &local, stop, |got, total| {
            if last.elapsed() > Duration::from_millis(250) {
                last = Instant::now();
                s.progress(id, 0.99, Some(format!("copying {} of {} MB", mb(got), mb(total))));
            }
        })?;
        Ok(local)
    };
    let read = |p: &Path| std::fs::read_to_string(p).map_err(|e| anyhow!("{}: {e}", p.display()));
    let res = (|| -> Result<()> {
        match &job.kind {
            JobKind::Transcript { .. } => {
                let p = get("transcript.json")?;
                let t: formats::Transcript = formats::load(&p)?;
                formats::save(&final_path, &t)?;
            }
            JobKind::Subject => {
                let p = get("subject.json")?;
                let t: formats::SubjectTrack = formats::load(&p)?;
                formats::save(&final_path, &t)?;
            }
            JobKind::Scenes => {
                let p = get("scenes.txt")?;
                let sc = remote::parse_scenes(&read(&p)?, job.media.duration, 10.0);
                formats::save(&final_path, &sc)?;
            }
            JobKind::Stabilize => {
                let gm = read(&get("global_motions.trf")?)?;
                let pts = read(&get("pts.txt")?)?;
                let start: f64 = read(&get("start.txt")?)?.trim().parse().unwrap_or(0.0);
                let size = read(&get("size.txt")?)?;
                let (aw, ah) = size.trim().split_once('x').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))).unwrap_or((job.media.width, job.media.height));
                let motions = stabilize::parse_global_motions(&gm);
                let times = stabilize::parse_pts(&pts, start);
                let fps = if job.media.fps > 0.0 { job.media.fps } else { 30.0 };
                let frames = stabilize::corrections(&motions, &times, fps, aw, ah, job.media.width.max(aw), job.media.height.max(ah), 0.33, 1.3);
                formats::save(&final_path, &frames)?;
            }
            JobKind::Proxy => {
                let p = get("proxy.mp4")?;
                std::fs::rename(&p, &final_path).or_else(|_| std::fs::copy(&p, &final_path).map(|_| ()))?;
                // Keep a copy on the helper so scenes / stabilize / subject decode it.
                let _ = h.run(&format!("mv -f {jd}/proxy.mp4 {}/{}.proxy.mp4", remote::media_dir(), job.media.key));
            }
            JobKind::OpticalFlow { .. } => {
                let p = get("flow.mp4")?;
                std::fs::rename(&p, &final_path).or_else(|_| std::fs::copy(&p, &final_path).map(|_| ()))?;
            }
            _ => bail!("not a helper job"),
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    res?;
    Ok(final_path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::{ItemKind, Speed, Stream};

    #[test]
    fn flow_request_rates() {
        let item = Item {
            id: razor_core::ItemId(1),
            name: String::new(),
            start: Time::ZERO,
            duration: Time::from_secs(2.0),
            kind: ItemKind::Media { media: MediaId(1), source_in: Time::from_secs(10.0), speed: Speed { rate: 0.25, ..Default::default() }, stream: Stream::Video },
            effects: Vec::new(),
            enabled: true,
            link: None,
            group: None,
            label: Default::default(),
            markers: Vec::new(),
        };
        let (r, fps) = flow_request(&item, Rate::FPS_30, Time::from_secs(60.0)).unwrap();
        assert_eq!(fps, Rate::new(120, 1));
        assert!(r.start < Time::from_secs(10.0) && r.end > Time::from_secs(10.5) && r.end < Time::from_secs(10.6));
        let (_, fps) = flow_request(&item, Rate::FPS_29_97, Time::from_secs(60.0)).unwrap();
        assert!((fps.fps() - 119.88).abs() < 0.01, "{fps:?}");
    }

    #[test]
    fn job_kind_serde() {
        let k = JobKind::OpticalFlow { range: TimeRange::new(Time(1), Time(2)), fps: Rate::new(120, 1) };
        let s = serde_json::to_string(&k).unwrap();
        assert_eq!(serde_json::from_str::<JobKind>(&s).unwrap(), k);
        let t: JobKind = serde_json::from_str(r#"{"type":"transcript"}"#).unwrap();
        assert_eq!(t, JobKind::transcript());
    }
}
