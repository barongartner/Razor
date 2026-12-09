//! The engine thread's state machine: transport + clock, lookahead planning, decode requests,
//! render dispatch, the composited-frame cache, presentation with drop policy, render previews
//! and stats. Single threaded and driven by events (`command`, `on_decoded`, `on_rendered`,
//! `on_internal`) followed by `tick`, so tests can run it on a simulated clock.

use crate::cache::{FrameCache, FrameKey, Lookup};
use crate::clock::{ClockSource, PlaybackClock, time_to_dur};
use crate::fingerprint::{Files, NeedSpec, graph_needs, source_fingerprint};
use crate::previews::{PreviewIndex, PreviewSegment, frames_to_ranges};
use crate::render::{RenderDone, RenderHandle, RenderJob, RenderRequest};
use crate::stats::{Stats, StatsState, ewma};
use crate::transport::{Mode, ShuttleKey, Transport};
use crate::*;
use crossbeam_channel::Sender;
use parking_lot::Mutex;
use razor_core::{FrameGraph, Rate, SequenceId, Time, TimeRange, resolve_frame};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Display renders in flight at once (keeps latency low; the GPU is one queue anyway).
const MAX_RENDERS: usize = 2;
const MAX_PREVIEW_RENDERS: usize = 1;
/// Frames requested beyond the ones the measured latency says are the earliest reachable.
const LOOKAHEAD_MARGIN: usize = 6;
const MIN_DEPTH: usize = 3;
const MAX_DEPTH: usize = 48;
/// Playback frames decoding at once. Requesting more than the decode pool can serve only
/// queues them, which raises latency and wastes work on frames that end up too late; with a cap
/// the frames that get decoded are the nearest ones that can still make it.
const MAX_INFLIGHT: usize = 8;
/// A frame whose decode is under way stays wanted this many frames past its time.
const KEEP_LATE: i64 = 8;
/// Shuttle at or above this speed decodes the nearest keyframe instead of the exact frame.
const FAST_SHUTTLE: f64 = 4.0;
/// Render-preview frames decoding or rendering at once.
const PREVIEW_AHEAD: usize = 6;
/// Render-bar validity checks per tick after an edit.
const BAR_CHECK_PER_TICK: usize = 48;
/// Scale flag for keyframe-fast composites (scrub and fast shuttle), cached apart from exact
/// frames so they never stand in for one outside scrubbing and fast shuttle.
const INEXACT: u16 = 0x8000;
/// Auto preview resolution: display ticks per verdict, the share of them dropped that steps the
/// playing scale down (half, then quarter), and the lowest it goes. It only steps down while
/// compositing takes at least `ADAPT_RENDER_SHARE` of a frame's time: decoders always decode
/// whole frames, so when decoding is what's late a smaller picture wouldn't help. After
/// `ADAPT_UP_AFTER` verdicts in a row without a drop it steps back up.
const ADAPT_TICKS: u32 = 30;
const ADAPT_DROP_SHARE: f64 = 0.2;
const ADAPT_RENDER_SHARE: f64 = 0.4;
const ADAPT_UP_AFTER: u32 = 5;
const MIN_AUTO_SCALE: u16 = 250;
/// Playback start-up (first decodes, pipelines warming) doesn't count against the scale.
const ADAPT_WARMUP: Duration = Duration::from_millis(1000);

pub(crate) enum Cmd {
    SetProject(Arc<Project>),
    SetTarget(Option<Target>),
    Seek(Time),
    Play,
    Pause,
    Toggle,
    Key(ShuttleKey, bool),
    Step(i64),
    SetLoop(bool),
    SetLoopRange(Option<TimeRange>),
    PlayAround,
    PlayInToOut,
    ScrubTo(Time),
    ScrubEnd,
    SetScale { playing: f32, paused: f32 },
    SetCacheBudget(usize),
    RenderPreviews(Option<TimeRange>),
    CancelPreviews,
    ClearPreviews,
    Sync(Sender<()>),
    Shutdown,
}

pub(crate) enum Internal {
    PreviewDone { seg: PreviewSegment, result: Result<(), String> },
}

/// The frame on screen, as the UI reads it.
#[derive(Clone, Debug)]
pub struct Presented<O> {
    pub frame: O,
    /// Start time of the frame (sequence time, or source time in the source monitor).
    pub time: Time,
    /// False for a scrub approximation (nearest keyframe) or a lower-resolution stand-in.
    pub exact: bool,
    /// Project revision it was drawn from.
    pub revision: u64,
}

/// What the engine thread publishes for the UI after every tick.
pub(crate) struct Published<O> {
    pub latest: Option<Presented<O>>,
    pub playhead: Time,
    pub mode: Mode,
    pub speed: f64,
    pub duration: Time,
    pub rate: Rate,
    pub looping: bool,
    pub stats: Stats,
    pub heavy: Vec<TimeRange>,
    pub rendered: Vec<TimeRange>,
}

impl<O> Default for Published<O> {
    fn default() -> Self {
        Published {
            latest: None,
            playhead: Time::ZERO,
            mode: Mode::Paused,
            speed: 0.0,
            duration: Time::ZERO,
            rate: Rate::FPS_30,
            looping: false,
            stats: Stats::default(),
            heavy: Vec::new(),
            rendered: Vec::new(),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    /// Exact frame for display; cached.
    Exact,
    /// Keyframe-fast frame for scrubbing and fast shuttle; cached only if it came out exact.
    Fast,
    /// A render-preview frame; goes to the encoder.
    Preview,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum JobState {
    Decoding,
    Ready,
    Rendering,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum State {
    Ready,
    Pending,
    Started,
    Unavailable,
}

struct Need<F> {
    spec: NeedSpec,
    req: Option<RequestId>,
    result: Option<LayerFrame<F>>,
}

struct Job<F> {
    key: FrameKey,
    kind: Kind,
    prio: Priority,
    fingerprint: u64,
    revision: u64,
    graph: Option<FrameGraph>,
    single: Option<(u32, u32)>,
    needs: Vec<Need<F>>,
    pending: usize,
    state: JobState,
    /// False once nobody wants it on screen; it still finishes into the cache.
    wanted: bool,
    exact: bool,
    from_preview: bool,
    created: Duration,
}

type ReqKey = (Arc<str>, Time, DecodeMode);

struct Req {
    key: ReqKey,
    subs: Vec<u64>,
    submitted: Duration,
    /// Requests already outstanding when this one was submitted.
    ahead: usize,
    /// Submitted while playing: only these teach the throughput model (paused frames and
    /// scrubbing are random access with seeks, nothing like playing in order).
    playback: bool,
}

/// A resolved frame ready to become a job. Its decode needs are in `Core::scratch_needs`.
struct Prep {
    graph: Option<FrameGraph>,
    fp: u64,
    single: Option<(u32, u32)>,
    from_preview: bool,
}

#[derive(Copy, Clone, Debug)]
struct Info {
    rate: Rate,
    duration: Time,
}

struct Orphan {
    submitted: Duration,
    ahead: usize,
    playback: bool,
    /// Old enough in the queue that a worker probably had it when it was cancelled.
    running: bool,
}

struct Shown {
    target: Target,
    frame: i64,
    scale: u16,
    exact: bool,
    rev: u64,
}

struct PreviewRun<O> {
    id: u64,
    seq: SequenceId,
    rate: Rate,
    start: i64,
    end: i64,
    next_plan: i64,
    next_push: i64,
    in_flight: usize,
    done: BTreeMap<i64, Result<O, String>>,
    encoder: Option<Box<dyn PreviewEncoder<O>>>,
    path: PathBuf,
    width: u32,
    height: u32,
    hashes: Vec<u64>,
}

pub(crate) struct CoreParts<D: DecodeService, O: FrameHandle> {
    pub time: Arc<dyn TimeSource>,
    pub decoder: Arc<D>,
    pub render: RenderHandle<D::Frame, O>,
    pub audio: Option<Arc<dyn AudioOut>>,
    pub encoders: Option<Arc<dyn PreviewEncoderFactory<O>>>,
    pub decode_tx: Sender<DecodeResult<D::Frame>>,
    pub render_tx: Sender<RenderDone<O>>,
    pub internal_tx: Sender<Internal>,
    pub publish: Arc<Mutex<Published<O>>>,
    pub on_present: Option<Arc<dyn Fn() + Send + Sync>>,
    pub cache_bytes: usize,
    pub play_scale: f32,
    pub paused_scale: f32,
    pub around: (Time, Time),
}

pub(crate) struct Core<D: DecodeService, O: FrameHandle> {
    time: Arc<dyn TimeSource>,
    decoder: Arc<D>,
    render: RenderHandle<D::Frame, O>,
    audio: Option<Arc<dyn AudioOut>>,
    encoders: Option<Arc<dyn PreviewEncoderFactory<O>>>,
    decode_tx: Sender<DecodeResult<D::Frame>>,
    render_tx: Sender<RenderDone<O>>,
    internal_tx: Sender<Internal>,
    publish: Arc<Mutex<Published<O>>>,
    on_present: Option<Arc<dyn Fn() + Send + Sync>>,

    project: Option<Arc<Project>>,
    /// Engine-local revision: bumped for every new project Arc (two different projects can
    /// share a `Project::revision` number, so that alone can't key the cache).
    rev: u64,
    target: Option<Target>,
    info: Option<Info>,
    files: Files,
    remembered: HashMap<Target, Time>,

    transport: Transport,
    clock: PlaybackClock,
    applied_epoch: u64,
    audio_running: bool,
    grid_origin: i64,
    play_scale: u16,
    paused_scale: u16,
    /// The playing scale in use: `play_scale`, or lower after playback kept dropping frames.
    auto_scale: u16,
    /// Display ticks and dropped ones since the last auto-scale verdict, clean verdicts in a
    /// row, and when play began.
    adapt: (u32, u32),
    adapt_clean: u32,
    play_began: Duration,
    around: (Time, Time),

    cache: FrameCache<O>,
    jobs: HashMap<u64, Job<D::Frame>>,
    job_index: HashMap<(FrameKey, Kind), u64>,
    next_job: u64,
    reqs: HashMap<RequestId, Req>,
    req_index: HashMap<ReqKey, RequestId>,
    next_req: RequestId,
    ready: Vec<u64>,
    renders_display: usize,
    renders_preview: usize,
    failed: BTreeSet<(i64, u16)>,
    scrub_job: Option<u64>,

    shown: Option<Shown>,
    last_target: Option<i64>,
    last_target_shown: bool,
    /// Planned-to-composited latency of display frames, smoothed (stats).
    lat: Duration,
    /// Decode time of a request that had nothing queued ahead of it, smoothed.
    svc: Option<Duration>,
    /// Time between decode completions while the decoder had more work: 1 / throughput.
    interval: Option<Duration>,
    busy_since: Option<Duration>,
    /// Cancelled requests that may still finish because a worker already runs them. Their
    /// results still teach the throughput model, and until then they occupy the pool.
    orphans: HashMap<RequestId, Orphan>,
    /// Lookahead scratch: (last display tick index, frame).
    plan_frames: Vec<(usize, i64)>,
    /// When the last playback frame was started (requests are paced to decode throughput).
    last_start: Duration,
    /// Age of the oldest request still waiting with nothing ahead of it: decode takes at least
    /// this long, even before the first result says so.
    svc_floor: Duration,

    stats: StatsState,
    heavy: BTreeSet<i64>,
    heavy_dirty: bool,
    rendered_dirty: bool,

    previews: PreviewIndex,
    preview_queue: VecDeque<(SequenceId, i64, i64)>,
    preview_run: Option<PreviewRun<O>>,
    bar_cursor: usize,

    scratch_needs: Vec<NeedSpec>,
    need_pool: Vec<Vec<Need<D::Frame>>>,
    subs_pool: Vec<Vec<u64>>,
    wanted: Vec<(FrameKey, Kind)>,
    drop_list: Vec<u64>,
    cancel_list: Vec<RequestId>,
    syncs: Vec<Sender<()>>,
}

fn scale_of(s: f32) -> u16 {
    (s.clamp(0.05, 1.0) * 1000.0).round() as u16
}

fn scaled(w: u32, h: u32, scale: u16) -> (u32, u32) {
    let k = scale as f64 / 1000.0;
    (((w as f64 * k).round() as u32).max(1), ((h as f64 * k).round() as u32).max(1))
}

impl<D: DecodeService, O: FrameHandle> Core<D, O> {
    pub fn new(p: CoreParts<D, O>) -> Core<D, O> {
        Core {
            time: p.time,
            decoder: p.decoder,
            render: p.render,
            audio: p.audio,
            encoders: p.encoders,
            decode_tx: p.decode_tx,
            render_tx: p.render_tx,
            internal_tx: p.internal_tx,
            publish: p.publish,
            on_present: p.on_present,
            project: None,
            rev: 0,
            target: None,
            info: None,
            files: Files::default(),
            remembered: HashMap::new(),
            transport: Transport::new(Rate::FPS_30, Time::ZERO),
            clock: PlaybackClock::new(),
            applied_epoch: 0,
            audio_running: false,
            grid_origin: 0,
            play_scale: scale_of(p.play_scale),
            paused_scale: scale_of(p.paused_scale),
            auto_scale: scale_of(p.play_scale),
            adapt: (0, 0),
            adapt_clean: 0,
            play_began: Duration::ZERO,
            around: p.around,
            cache: FrameCache::new(p.cache_bytes),
            jobs: HashMap::with_capacity(128),
            job_index: HashMap::with_capacity(128),
            next_job: 1,
            reqs: HashMap::with_capacity(256),
            req_index: HashMap::with_capacity(256),
            next_req: 1,
            ready: Vec::with_capacity(64),
            renders_display: 0,
            renders_preview: 0,
            failed: BTreeSet::new(),
            scrub_job: None,
            shown: None,
            last_target: None,
            last_target_shown: false,
            lat: Duration::ZERO,
            svc: None,
            interval: None,
            busy_since: None,
            orphans: HashMap::new(),
            plan_frames: Vec::with_capacity(MAX_DEPTH + 1),
            last_start: Duration::ZERO,
            svc_floor: Duration::ZERO,
            stats: StatsState::new(),
            heavy: BTreeSet::new(),
            heavy_dirty: false,
            rendered_dirty: false,
            previews: PreviewIndex::empty(),
            preview_queue: VecDeque::new(),
            preview_run: None,
            bar_cursor: 0,
            scratch_needs: Vec::with_capacity(16),
            need_pool: Vec::new(),
            subs_pool: Vec::new(),
            wanted: Vec::with_capacity(64),
            drop_list: Vec::with_capacity(64),
            cancel_list: Vec::with_capacity(64),
            syncs: Vec::new(),
        }
    }

    pub fn now(&self) -> Duration {
        self.time.now()
    }

    // -----------------------------------------------------------------------------------------
    // Events
    // -----------------------------------------------------------------------------------------

    /// Apply a command. False on shutdown.
    pub fn command(&mut self, cmd: Cmd) -> bool {
        let now = self.now();
        self.advance_clock(now);
        match cmd {
            Cmd::SetProject(p) => self.set_project(p),
            Cmd::SetTarget(t) => self.set_target(t),
            Cmd::Seek(t) => self.transport.seek(t),
            Cmd::Play => self.transport.play(),
            Cmd::Pause => self.transport.pause(),
            Cmd::Toggle => self.transport.toggle(),
            Cmd::Key(k, true) => self.transport.press(k, now),
            Cmd::Key(k, false) => self.transport.release(k, now),
            Cmd::Step(n) => self.transport.step(n),
            Cmd::SetLoop(on) => self.transport.set_loop(on),
            Cmd::SetLoopRange(r) => self.transport.set_loop_range(r),
            Cmd::PlayAround => self.transport.play_around(self.around.0, self.around.1),
            Cmd::PlayInToOut => self.transport.play_in_to_out(),
            Cmd::ScrubTo(t) => {
                self.transport.scrub_to(t);
                if let Some(a) = &self.audio {
                    a.scrub(self.transport.pos());
                }
            }
            Cmd::ScrubEnd => self.transport.scrub_end(),
            Cmd::SetScale { playing, paused } => {
                self.play_scale = scale_of(playing);
                self.paused_scale = scale_of(paused);
                self.auto_scale = self.play_scale;
            }
            Cmd::SetCacheBudget(b) => self.cache.set_budget(b),
            Cmd::RenderPreviews(r) => self.queue_previews(r),
            Cmd::CancelPreviews => {
                self.preview_queue.clear();
                self.fail_preview();
            }
            Cmd::ClearPreviews => {
                self.fail_preview();
                self.previews.clear();
                self.rendered_dirty = true;
            }
            Cmd::Sync(tx) => self.syncs.push(tx),
            Cmd::Shutdown => {
                if self.audio_running {
                    if let Some(a) = &self.audio {
                        a.stop();
                    }
                }
                return false;
            }
        }
        self.apply_epoch(now);
        true
    }

    pub fn on_decoded(&mut self, r: DecodeResult<D::Frame>) {
        let now = self.now();
        let Some(req) = self.reqs.remove(&r.id) else {
            if let Some(o) = self.orphans.remove(&r.id) {
                self.note_completion(now, o.submitted, o.ahead, o.playback);
            }
            return;
        };
        self.req_index.remove(&req.key);
        self.note_completion(now, req.submitted, req.ahead, req.playback);
        let lf = match r.result {
            Ok(d) => LayerFrame::Ready(d),
            Err(e) => LayerFrame::Failed(e),
        };
        for &jid in &req.subs {
            let Some(job) = self.jobs.get_mut(&jid) else { continue };
            for n in job.needs.iter_mut() {
                if n.req == Some(r.id) && n.result.is_none() {
                    n.result = Some(lf.clone());
                    job.pending -= 1;
                }
            }
            if job.pending == 0 && job.state == JobState::Decoding {
                job.state = JobState::Ready;
                self.ready.push(jid);
            }
        }
        let mut subs = req.subs;
        subs.clear();
        self.subs_pool.push(subs);
    }

    /// Feed the decode throughput model (playback requests only: scrubbing a clip and then
    /// pressing Play used to start playback with the seeks' slow numbers, and drop frames).
    fn note_completion(&mut self, now: Duration, submitted: Duration, ahead: usize, playback: bool) {
        let l = now.saturating_sub(submitted);
        self.stats.s.decode_ms = ewma(self.stats.s.decode_ms, l.as_secs_f32() * 1000.0, 0.1);
        if playback {
            if ahead == 0 {
                self.svc = Some(self.svc.map_or(l, |s| (s * 3 + l) / 4));
            }
            if let Some(prev) = self.busy_since {
                let i = now.saturating_sub(prev);
                self.interval = Some(self.interval.map_or(i, |x| (x * 4 + i) / 5));
            }
        }
        self.busy_since = (!self.reqs.is_empty()).then_some(now);
    }

    /// Decode workers that run at once, from service time over completion interval (1 until
    /// both are known).
    fn parallelism(&self) -> usize {
        match (self.svc, self.interval) {
            (Some(s), Some(i)) if !i.is_zero() => ((s.as_secs_f64() / i.as_secs_f64()).round() as usize).clamp(1, 16),
            (Some(_), Some(_)) => 16,
            _ => 1,
        }
    }

    /// Cancelled requests still holding a worker (never more than there are workers).
    fn running_orphans(&self, now: Duration) -> usize {
        let limit = self.svc.unwrap_or(Duration::ZERO) * 2 + Duration::from_millis(20);
        let n = self.orphans.values().filter(|o| o.running && now.saturating_sub(o.submitted) < limit).count();
        n.min(self.parallelism())
    }

    /// When a decode submitted now would be decoded and composited, with `ahead` requests
    /// queued or running before it.
    fn predicted(&self, ahead: usize) -> Duration {
        let render = Duration::from_secs_f32(self.stats.s.render_ms.max(0.0) / 1000.0);
        let svc = self.svc.unwrap_or(Duration::ZERO).max(self.svc_floor);
        let interval = self.interval.unwrap_or(svc);
        // A quarter on top: completion times scatter around the average.
        svc.max(interval * (ahead as u32 + 1)) * 5 / 4 + render
    }

    pub fn on_rendered(&mut self, d: RenderDone<O>) {
        let Some(mut job) = self.jobs.remove(&d.tag) else { return };
        if self.job_index.get(&(job.key, job.kind)) == Some(&d.tag) {
            self.job_index.remove(&(job.key, job.kind));
        }
        if job.kind == Kind::Preview {
            self.renders_preview = self.renders_preview.saturating_sub(1);
        } else {
            self.renders_display = self.renders_display.saturating_sub(1);
        }
        if self.scrub_job == Some(d.tag) {
            self.scrub_job = None;
        }
        let now = self.now();
        self.stats.s.render_ms = ewma(self.stats.s.render_ms, d.took.as_secs_f32() * 1000.0, 0.1);
        match d.result {
            Ok(out) => {
                if job.kind == Kind::Preview {
                    self.preview_frame_done(job.key.frame, Ok(out));
                } else {
                    if job.wanted && self.transport.playing() {
                        let l = now.saturating_sub(job.created);
                        self.lat = if self.lat.is_zero() { l } else { (self.lat * 4 + l) / 5 };
                        self.stats.s.latency_ms = self.lat.as_secs_f32() * 1000.0;
                    }
                    if job.from_preview {
                        self.stats.s.preview_frames += 1;
                    }
                    let mut key = job.key;
                    if !job.exact {
                        key.scale |= INEXACT;
                    }
                    // A render from before an edit doesn't replace one made after it.
                    let superseded = job.revision != self.rev && self.cache.peek(&key, self.rev).is_some();
                    if (job.exact || job.kind == Kind::Fast) && !superseded {
                        self.cache.insert(key, out.clone(), job.fingerprint, job.revision);
                    }
                    if job.wanted && job.revision == self.rev {
                        self.offer(key, out, job.exact);
                    }
                }
            }
            Err(e) => {
                if job.kind == Kind::Preview {
                    self.preview_frame_done(job.key.frame, Err(e));
                } else {
                    self.failed.insert((job.key.frame, job.key.scale));
                }
            }
        }
        job.needs.clear();
        self.need_pool.push(std::mem::take(&mut job.needs));
    }

    pub fn on_internal(&mut self, m: Internal) {
        match m {
            Internal::PreviewDone { seg, result } => match result {
                Ok(()) => {
                    self.previews.add(seg);
                    self.previews.checked_rev = None;
                    self.bar_cursor = 0;
                    self.rendered_dirty = true;
                }
                Err(_) => {
                    let _ = std::fs::remove_file(&seg.path);
                }
            },
        }
    }

    /// Run after every batch of events (and on wake-ups): advance the clock, present, plan,
    /// dispatch, publish.
    pub fn tick(&mut self) {
        let now = self.now();
        self.transport.update(now);
        self.advance_clock(now);
        if self.transport.playing() {
            let tf = self.target_frame();
            if self.last_target != Some(tf) {
                if let Some(prev) = self.last_target {
                    let dropped = !self.last_target_shown;
                    if dropped {
                        self.stats.s.dropped += 1;
                        if self.transport.speed().abs() <= 1.0 && matches!(self.target, Some(Target::Sequence(_))) {
                            self.heavy.insert(prev);
                            self.heavy_dirty = true;
                        }
                    }
                    self.adapt_scale(now, dropped);
                }
                self.last_target = Some(tf);
                self.last_target_shown = self.shown.as_ref().is_some_and(|s| Some(s.target) == self.target && s.frame == tf);
            }
        } else {
            self.last_target = None;
        }
        self.plan(now);
        self.present_best();
        self.dispatch();
        self.check_bar();
        self.publish(now);
        for s in self.syncs.drain(..) {
            let _ = s.send(());
        }
    }

    /// How long the engine thread may sleep before the next tick. None: until an event.
    pub fn next_wake(&self, now: Duration) -> Option<Duration> {
        let mut w: Option<Duration> = None;
        let mut min = |d: Duration| w = Some(w.map_or(d, |x: Duration| x.min(d)));
        if self.transport.playing() {
            if let Some(info) = self.info {
                let d = if self.clock.source() == ClockSource::AudioPending {
                    Duration::from_millis(2)
                } else {
                    let pos = self.transport.pos();
                    let tf = self.target_frame();
                    let m = self.grid_step();
                    let dist = if self.transport.speed() >= 0.0 {
                        Time::from_frames(tf + m, info.rate) - pos
                    } else {
                        pos - Time::from_frames(tf - m + 1, info.rate) + Time(1)
                    };
                    self.clock.wall_for(dist) + Duration::from_micros(100)
                };
                min(d.max(Duration::from_micros(500)));
            }
        }
        if let Some(t) = self.transport.next_timer(now) {
            min(t);
        }
        if !self.transport.playing() && self.bar_pending() {
            min(Duration::from_millis(1));
        }
        w
    }

    // -----------------------------------------------------------------------------------------
    // Project and target
    // -----------------------------------------------------------------------------------------

    fn set_project(&mut self, p: Arc<Project>) {
        if self.project.as_ref().is_some_and(|old| Arc::ptr_eq(old, &p)) {
            return;
        }
        self.rev += 1;
        self.files.rebuild(&p);
        let dir = Path::new(&p.settings.cache_dir).join("Render Previews");
        if self.previews.dir() != Some(dir.as_path()) {
            self.previews = PreviewIndex::open(dir);
            self.rendered_dirty = true;
        }
        self.previews.checked_rev = None;
        self.bar_cursor = 0;
        self.project = Some(p);
        self.failed.clear();
        self.refresh_target();
        self.revalidate_jobs();
    }

    fn refresh_target(&mut self) {
        let mut bounds = None;
        if let (Some(t), Some(p)) = (self.target, &self.project) {
            match t {
                Target::Sequence(id) => {
                    if let Some(s) = p.sequence(id) {
                        bounds = Some((Info { rate: s.settings.rate, duration: s.duration() }, s.mark_in, s.mark_out));
                    }
                }
                Target::Source(m) => {
                    if let Some(item) = p.media(m) {
                        let rate = item.info.video.as_ref().map(|v| v.rate).unwrap_or_default();
                        let duration =
                            if item.info.duration >= Time::MAX { p.default_still_duration() } else { item.info.duration };
                        let (a, b) = p.source_marks(m);
                        bounds = Some((Info { rate, duration }, a, b));
                    }
                }
            }
        }
        self.transport.set_stop_at_out(matches!(self.target, Some(Target::Source(_))));
        match bounds {
            Some((info, a, b)) => {
                self.info = Some(info);
                self.transport.set_bounds(info.duration, info.rate, a, b);
            }
            None => {
                self.info = None;
                self.transport.set_bounds(Time::ZERO, Rate::FPS_30, None, None);
            }
        }
        if let Some(a) = &self.audio {
            let program = match (self.target, &self.project) {
                (Some(Target::Sequence(sequence)), Some(p)) => AudioProgram::Sequence { project: p.clone(), sequence },
                (Some(Target::Source(media)), Some(p)) => AudioProgram::Source { project: p.clone(), media },
                _ => AudioProgram::Silence,
            };
            a.set_program(program);
        }
    }

    fn set_target(&mut self, t: Option<Target>) {
        if t == self.target {
            return;
        }
        if let Some(old) = self.target {
            self.remembered.insert(old, self.transport.pos());
        }
        if self.transport.mode() != Mode::Paused {
            self.transport.pause();
        }
        self.target = t;
        self.shown = None;
        self.auto_scale = self.play_scale;
        self.heavy.clear();
        self.heavy_dirty = true;
        self.rendered_dirty = true;
        self.failed.clear();
        self.refresh_target();
        let pos = t.and_then(|t| self.remembered.get(&t).copied()).unwrap_or(Time::ZERO);
        self.transport.seek(pos);
        self.publish.lock().latest = None;
    }

    /// After an edit: keep queued jobs whose content didn't change, drop the rest.
    fn revalidate_jobs(&mut self) {
        let mut list = std::mem::take(&mut self.drop_list);
        list.clear();
        list.extend(self.jobs.iter().filter(|(_, j)| j.kind != Kind::Preview).map(|(id, _)| *id));
        for &id in &list {
            let (key, kind, fp, rendering) = {
                let j = &self.jobs[&id];
                (j.key, j.kind, j.fingerprint, j.state == JobState::Rendering)
            };
            let ok = self.prepare(key.target, key.frame, kind, key.scale).is_some_and(|p| p.fp == fp);
            if ok {
                self.jobs.get_mut(&id).unwrap().revision = self.rev;
            } else if rendering {
                // Already on the render thread with the old content: let it finish into the
                // cache (undo can revive it) but never onto the screen, and free its slot so
                // the edited frame starts now.
                self.jobs.get_mut(&id).unwrap().wanted = false;
                if self.job_index.get(&(key, kind)) == Some(&id) {
                    self.job_index.remove(&(key, kind));
                }
                if self.scrub_job == Some(id) {
                    self.scrub_job = None;
                }
            } else {
                self.drop_job(id);
            }
        }
        list.clear();
        self.drop_list = list;
        self.flush_cancels();
    }

    // -----------------------------------------------------------------------------------------
    // Clock
    // -----------------------------------------------------------------------------------------

    fn apply_epoch(&mut self, now: Duration) {
        if self.transport.epoch() == self.applied_epoch {
            return;
        }
        self.applied_epoch = self.transport.epoch();
        self.last_target = None;
        let pos = self.transport.pos();
        if self.transport.playing() {
            let speed = self.transport.speed();
            let audio_ok = match &self.audio {
                Some(a) => {
                    self.audio_running = true;
                    a.play(pos, speed)
                }
                None => false,
            };
            self.clock.start(now, pos, speed, audio_ok);
            self.play_began = now;
            self.adapt = (0, 0);
            self.adapt_clean = 0;
            self.grid_origin = self.info.map(|i| pos.frame(i.rate)).unwrap_or(0);
        } else {
            self.clock.stop(pos);
            if self.audio_running {
                self.audio_running = false;
                if let Some(a) = &self.audio {
                    a.stop();
                }
            }
        }
    }

    fn advance_clock(&mut self, now: Duration) {
        self.apply_epoch(now);
        if self.transport.playing() {
            let p = self.clock.position(now, self.audio.as_deref());
            self.transport.advance(p);
            self.apply_epoch(now);
        }
    }

    fn dir(&self) -> i64 {
        if self.transport.speed() < 0.0 { -1 } else { 1 }
    }

    /// Frames between presented frames: 1, or the shuttle speed at 2x and up (8x shows every
    /// 8th frame at the sequence rate).
    fn grid_step(&self) -> i64 {
        let s = self.transport.speed().abs();
        if self.transport.playing() && s > 1.0 { s.round() as i64 } else { 1 }
    }

    /// The frame that should be on screen now.
    fn target_frame(&self) -> i64 {
        let Some(info) = self.info else { return 0 };
        let f = self.transport.pos().frame(info.rate);
        let m = self.grid_step();
        if m == 1 {
            return f;
        }
        let o = self.grid_origin;
        if self.transport.speed() > 0.0 { o + (f - o).div_euclid(m) * m } else { o - (o - f).div_euclid(m) * m }
    }

    fn cur_scale(&self) -> u16 {
        match self.transport.mode() {
            Mode::Paused => self.paused_scale,
            Mode::Playing => self.auto_scale,
            Mode::Scrubbing => self.play_scale,
        }
    }

    /// A scale auto preview resolution used before stepping down to the current one.
    fn above_on_ladder(&self, s: u16) -> bool {
        let mut x = self.play_scale;
        while x > self.auto_scale {
            if x == s {
                return true;
            }
            x = (x / 2).max(MIN_AUTO_SCALE);
        }
        false
    }

    /// A job for this frame is already running at a higher rung of the ladder.
    fn ladder_job(&self, target: Target, frame: i64, kind: Kind) -> bool {
        let mut x = self.play_scale;
        while x > self.auto_scale {
            if self.job_index.contains_key(&(FrameKey { target, frame, scale: x }, kind)) {
                return true;
            }
            x = (x / 2).max(MIN_AUTO_SCALE);
        }
        false
    }

    /// Auto preview resolution: while 1x playback keeps dropping frames because compositing
    /// can't keep up, draw it smaller (half, then quarter of the playing scale); back up a step
    /// after a few seconds without a drop. Paused frames are always full quality.
    fn adapt_scale(&mut self, now: Duration, dropped: bool) {
        if self.transport.speed().abs() > 1.0 + 1e-9 || now.saturating_sub(self.play_began) < ADAPT_WARMUP {
            return;
        }
        self.adapt.0 += 1;
        if dropped {
            self.adapt.1 += 1;
        }
        if self.adapt.0 < ADAPT_TICKS {
            return;
        }
        let share = self.adapt.1 as f64 / self.adapt.0 as f64;
        let clean = self.adapt.1 == 0;
        self.adapt = (0, 0);
        let frame_ms = self.info.map(|i| i.rate.frame_duration().secs() * 1000.0).unwrap_or(33.3);
        let render_bound = self.stats.s.render_ms as f64 >= ADAPT_RENDER_SHARE * frame_ms;
        if share > ADAPT_DROP_SHARE && render_bound && self.auto_scale > MIN_AUTO_SCALE {
            self.auto_scale = (self.auto_scale / 2).max(MIN_AUTO_SCALE);
            self.stats.s.scale_steps += 1;
            self.adapt_clean = 0;
            return;
        }
        self.adapt_clean = if clean { self.adapt_clean + 1 } else { 0 };
        if self.adapt_clean >= ADAPT_UP_AFTER && self.auto_scale < self.play_scale {
            self.auto_scale = (self.auto_scale * 2).min(self.play_scale);
            self.adapt_clean = 0;
        }
    }

    // -----------------------------------------------------------------------------------------
    // Jobs
    // -----------------------------------------------------------------------------------------

    /// Resolve one frame: fingerprint, graph and decode needs (into `scratch_needs`).
    fn prepare(&mut self, target: Target, frame: i64, kind: Kind, scale: u16) -> Option<Prep> {
        let scale = scale & !INEXACT;
        let p = self.project.as_ref()?;
        match target {
            Target::Sequence(seq) => {
                let s = p.sequence(seq)?;
                let rate = s.settings.rate;
                let (w, h) = (s.settings.width, s.settings.height);
                let graph = resolve_frame(p, seq, Time::from_frames(frame, rate))?;
                let fp = graph_needs(&graph, &self.files, &mut self.scratch_needs);
                if kind != Kind::Preview {
                    if let Some((path, ft)) = self.previews.lookup(seq, rate, frame, fp) {
                        self.scratch_needs.clear();
                        self.scratch_needs.push(NeedSpec { media: None, time: ft, req_time: ft, path: Some(path), next: false });
                        return Some(Prep { graph: None, fp, single: Some(scaled(w, h, scale)), from_preview: true });
                    }
                }
                Some(Prep { graph: Some(graph), fp, single: None, from_preview: false })
            }
            Target::Source(m) => {
                let item = p.media(m)?;
                let rate = item.info.video.as_ref().map(|v| v.rate).unwrap_or_default();
                let t = Time::from_frames(frame, rate);
                let file = self.files.get(m);
                let fp = source_fingerprint(m, file, frame);
                let (w, h) = item.info.display_size().unwrap_or((1920, 1080));
                self.scratch_needs.clear();
                if item.info.has_video() {
                    self.scratch_needs.push(NeedSpec {
                        media: Some(m),
                        time: t,
                        req_time: if file.is_some_and(|c| c.still) { Time::ZERO } else { t },
                        path: file.map(|c| c.path.clone()),
                        next: false,
                    });
                }
                Some(Prep { graph: None, fp, single: Some(scaled(w, h, scale)), from_preview: false })
            }
        }
    }

    /// Ok when the frame is cached at the current revision (revalidating a stale entry by
    /// fingerprint). Err carries the resolved frame when resolving was needed anyway.
    fn check_cache(&mut self, key: FrameKey, kind: Kind) -> Result<(), Option<Prep>> {
        match self.cache.lookup(&key, self.rev) {
            Lookup::Hit(_) => Ok(()),
            Lookup::Miss => Err(None),
            Lookup::Stale(old) => {
                let Some(p) = self.prepare(key.target, key.frame, kind, key.scale) else { return Err(None) };
                if p.fp == old && self.cache.revalidate(&key, self.rev, p.fp).is_some() {
                    Ok(())
                } else {
                    self.cache.revalidate(&key, self.rev, p.fp);
                    Err(Some(p))
                }
            }
        }
    }

    fn known(&self, key: FrameKey, kind: Kind) -> bool {
        let inexact = FrameKey { scale: key.scale | INEXACT, ..key };
        self.cache.contains(&key)
            || self.job_index.contains_key(&(key, kind))
            || (kind == Kind::Fast
                && (self.job_index.contains_key(&(key, Kind::Exact)) || self.cache.contains(&inexact)))
    }

    /// Make sure a frame is cached or on its way.
    fn ensure(&mut self, target: Target, frame: i64, kind: Kind, prio: Priority, scale: u16) -> State {
        let key = FrameKey { target, frame, scale };
        if kind != Kind::Preview && self.failed.contains(&(frame, scale)) {
            return State::Unavailable;
        }
        let mut prep = None;
        if kind != Kind::Preview {
            match self.check_cache(key, kind) {
                Ok(()) => return State::Ready,
                Err(p) => prep = p,
            }
        }
        if kind == Kind::Fast {
            match self.check_cache(FrameKey { scale: scale | INEXACT, ..key }, kind) {
                Ok(()) => return State::Ready,
                Err(Some(p)) => prep = Some(p),
                Err(None) => {}
            }
        }
        let existing = self.job_index.get(&(key, kind)).copied().or_else(|| {
            if kind == Kind::Fast { self.job_index.get(&(key, Kind::Exact)).copied() } else { None }
        });
        if let Some(id) = existing {
            let j = self.jobs.get_mut(&id).expect("indexed job exists");
            j.wanted = true;
            if prio < j.prio {
                j.prio = prio;
            }
            let k = (j.key, j.kind);
            if kind != Kind::Preview {
                self.wanted.push(k);
            }
            return State::Pending;
        }
        let p = match prep {
            Some(p) => p,
            None => match self.prepare(target, frame, kind, scale) {
                Some(p) => p,
                None => return State::Unavailable,
            },
        };
        self.start_job(key, kind, prio, p);
        if kind != Kind::Preview {
            self.wanted.push((key, kind));
        }
        State::Started
    }

    fn start_job(&mut self, key: FrameKey, kind: Kind, prio: Priority, p: Prep) -> u64 {
        let id = self.next_job;
        self.next_job += 1;
        let now = self.now();
        let mode = if kind == Kind::Fast { DecodeMode::Fast } else { DecodeMode::Accurate };
        let mut needs = self.need_pool.pop().unwrap_or_default();
        let mut specs = std::mem::take(&mut self.scratch_needs);
        let mut pending = 0;
        for spec in specs.drain(..) {
            let (req, result) = match &spec.path {
                None => (None, Some(LayerFrame::Offline)),
                Some(path) => (Some(self.request(path.clone(), spec.req_time, mode, prio, spec.media, id, now)), None),
            };
            if req.is_some() {
                pending += 1;
            }
            needs.push(Need { spec, req, result });
        }
        self.scratch_needs = specs;
        let job = Job {
            key,
            kind,
            prio,
            fingerprint: p.fp,
            revision: self.rev,
            graph: p.graph,
            single: p.single,
            needs,
            pending,
            state: if pending == 0 { JobState::Ready } else { JobState::Decoding },
            wanted: true,
            exact: true,
            from_preview: p.from_preview,
            created: now,
        };
        self.jobs.insert(id, job);
        self.job_index.insert((key, kind), id);
        if pending == 0 {
            self.ready.push(id);
        }
        if kind == Kind::Exact {
            self.stats.s.cache_misses += 1;
        }
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn request(
        &mut self,
        path: Arc<str>,
        time: Time,
        mode: DecodeMode,
        prio: Priority,
        media: Option<MediaId>,
        job: u64,
        now: Duration,
    ) -> RequestId {
        // An accurate decode already on its way also serves a fast need.
        let mut existing = None;
        if mode == DecodeMode::Fast {
            existing = self.req_index.get(&(path.clone(), time, DecodeMode::Accurate)).copied();
        }
        let key: ReqKey = (path, time, mode);
        if existing.is_none() {
            existing = self.req_index.get(&key).copied();
        }
        if let Some(id) = existing {
            let r = self.reqs.get_mut(&id).expect("indexed request exists");
            if !r.subs.contains(&job) {
                r.subs.push(job);
            }
            return id;
        }
        let id = self.next_req;
        self.next_req += 1;
        self.decoder.submit(DecodeRequest { id, media, path: key.0.clone(), time, mode, priority: prio }, &self.decode_tx);
        let mut subs = self.subs_pool.pop().unwrap_or_default();
        subs.push(job);
        let ahead = self.reqs.len();
        self.req_index.insert(key.clone(), id);
        let playback = self.transport.playing();
        self.reqs.insert(id, Req { key, subs, submitted: now, ahead, playback });
        id
    }

    fn drop_job(&mut self, id: u64) {
        let Some(job) = self.jobs.get_mut(&id) else { return };
        if job.state == JobState::Rendering {
            job.wanted = false;
            return;
        }
        let mut job = self.jobs.remove(&id).unwrap();
        if self.job_index.get(&(job.key, job.kind)) == Some(&id) {
            self.job_index.remove(&(job.key, job.kind));
        }
        if job.state == JobState::Ready {
            self.ready.retain(|r| *r != id);
        }
        for n in &job.needs {
            if let (Some(r), None) = (n.req, &n.result) {
                self.unsubscribe(r, id);
            }
        }
        if self.scrub_job == Some(id) {
            self.scrub_job = None;
        }
        job.needs.clear();
        self.need_pool.push(std::mem::take(&mut job.needs));
    }

    fn unsubscribe(&mut self, r: RequestId, job: u64) {
        let Some(req) = self.reqs.get_mut(&r) else { return };
        req.subs.retain(|j| *j != job);
        if req.subs.is_empty() {
            let req = self.reqs.remove(&r).unwrap();
            self.req_index.remove(&req.key);
            self.cancel_list.push(r);
            self.subs_pool.push(req.subs);
            if self.orphans.len() > 1024 {
                let now = self.now();
                self.orphans.retain(|_, o| now.saturating_sub(o.submitted) < Duration::from_secs(10));
            }
            let rank = self.reqs.keys().filter(|&&k| k < r).count();
            let running = rank < self.parallelism();
            self.orphans.insert(r, Orphan { submitted: req.submitted, ahead: req.ahead, playback: req.playback, running });
            if self.reqs.is_empty() {
                // Idle from here: the next completion's gap isn't a throughput sample.
                self.busy_since = None;
            }
        }
    }

    fn flush_cancels(&mut self) {
        if !self.cancel_list.is_empty() {
            self.decoder.cancel(&self.cancel_list);
            self.cancel_list.clear();
        }
    }

    fn dispatch(&mut self) {
        loop {
            let tf = self.target_frame();
            let dir = self.dir();
            let mut best: Option<(usize, (Priority, i64))> = None;
            for (i, id) in self.ready.iter().enumerate() {
                let Some(j) = self.jobs.get(id) else { continue };
                let preview = j.kind == Kind::Preview;
                if preview && self.renders_preview >= MAX_PREVIEW_RENDERS {
                    continue;
                }
                if !preview && self.renders_display >= MAX_RENDERS {
                    continue;
                }
                let order = if preview { j.key.frame } else { ((j.key.frame - tf) * dir).abs() };
                let score = (j.prio, order);
                if best.is_none_or(|(_, s)| score < s) {
                    best = Some((i, score));
                }
            }
            let Some((i, _)) = best else { break };
            let id = self.ready.swap_remove(i);
            self.send_render(id);
        }
    }

    fn send_render(&mut self, id: u64) {
        let Some(job) = self.jobs.get_mut(&id) else { return };
        job.state = JobState::Rendering;
        let mut exact = true;
        let rj = if let Some((width, height)) = job.single {
            let frame = match job.needs.first_mut().and_then(|n| n.result.take()) {
                Some(LayerFrame::Ready(d)) => {
                    exact &= d.exact;
                    Some(d)
                }
                Some(LayerFrame::Failed(_)) => None,
                _ => None,
            };
            RenderJob::Single { frame, width, height }
        } else {
            let graph = job.graph.take().expect("graph job has a graph");
            let mut entries = Vec::with_capacity(job.needs.len());
            for i in 0..job.needs.len() {
                if job.needs[i].spec.next {
                    continue;
                }
                let frame = job.needs[i].result.take().unwrap_or(LayerFrame::Failed("not decoded".into()));
                if let LayerFrame::Ready(d) = &frame {
                    exact &= d.exact;
                }
                let (media, time) = (job.needs[i].spec.media.expect("layer need has media"), job.needs[i].spec.time);
                let next = job
                    .needs
                    .iter_mut()
                    .find(|n| n.spec.next && n.spec.media == Some(media) && n.spec.time == time)
                    .and_then(|n| n.result.take());
                entries.push(FrameEntry { media, time, frame, next });
            }
            RenderJob::Graph { graph, frames: FrameSet { entries }, scale: job.key.scale as f32 / 1000.0 }
        };
        job.exact = exact;
        let background = job.kind == Kind::Preview;
        if background {
            self.renders_preview += 1;
        } else {
            self.renders_display += 1;
        }
        if !self.render.submit(RenderRequest { tag: id, job: rj, reply: self.render_tx.clone() }, background) {
            // Render thread is gone: fail the job like a compositor error.
            self.on_rendered(RenderDone { tag: id, result: Err("render thread stopped".into()), took: Duration::ZERO });
        }
    }

    // -----------------------------------------------------------------------------------------
    // Planning
    // -----------------------------------------------------------------------------------------

    fn plan(&mut self, now: Duration) {
        self.wanted.clear();
        if let (Some(target), Some(info)) = (self.target, self.info) {
            match self.transport.mode() {
                Mode::Playing => self.plan_playing(target, info),
                Mode::Paused => self.plan_paused(target, info),
                Mode::Scrubbing => self.plan_scrub(target),
            }
        }
        let mut list = std::mem::take(&mut self.drop_list);
        list.clear();
        for (id, j) in self.jobs.iter_mut() {
            if j.kind == Kind::Preview || self.wanted.contains(&(j.key, j.kind)) {
                continue;
            }
            if j.state == JobState::Rendering {
                j.wanted = false;
            } else {
                list.push(*id);
            }
        }
        for &id in &list {
            self.drop_job(id);
        }
        list.clear();
        self.drop_list = list;
        if self.transport.mode() == Mode::Paused {
            self.plan_previews();
        }
        self.flush_cancels();
        let _ = now;
    }

    fn plan_playing(&mut self, target: Target, info: Info) {
        let now = self.now();
        let speed = self.transport.speed();
        let s = speed.abs().max(1e-6);
        let dir = self.dir();
        let m = self.grid_step();
        let fd = info.rate.frame_duration();
        // Wall time between presented frames, and until the current one's display ends.
        let wall_step = time_to_dur(fd.scale(m as f64 / s));
        let pos = self.transport.pos();
        let tf = self.target_frame();
        let first_end = if dir > 0 {
            time_to_dur((Time::from_frames(tf + m, info.rate) - pos).scale(1.0 / s))
        } else {
            time_to_dur((pos - Time::from_frames(tf - m + 1, info.rate)).scale(1.0 / s))
        };
        // Frames decoding at once: one queued behind each worker keeps the pool busy without
        // building a queue that makes everything late.
        let par = self.parallelism();
        let cap = (par + 1).clamp(2, MAX_INFLIGHT);
        self.svc_floor = self
            .reqs
            .values()
            .filter(|r| r.ahead == 0 && r.playback)
            .map(|r| now.saturating_sub(r.submitted))
            .max()
            .unwrap_or(Duration::ZERO);
        // Once every worker has a frame, start new ones no faster than frames come back, so
        // requests (and the frames shown) spread out evenly instead of in clumps.
        let pace = self.interval.unwrap_or(Duration::ZERO) * 9 / 10;
        // Plan as far ahead as a full decode queue takes to drain, plus a margin.
        let horizon = self.predicted(cap + self.parallelism());
        let k_min = if wall_step.is_zero() { 0 } else { (horizon.as_secs_f64() / wall_step.as_secs_f64()).ceil() as usize };
        let depth = (k_min + LOOKAHEAD_MARGIN).clamp(MIN_DEPTH, MAX_DEPTH);
        self.stats.s.lookahead = depth;
        let kind = if s >= FAST_SHUTTLE { Kind::Fast } else { Kind::Exact };
        let scale = self.auto_scale;

        // The frames to show next, in display order, each with the last tick that shows it.
        let mut frames = std::mem::take(&mut self.plan_frames);
        frames.clear();
        for k in 0..=depth {
            let t_lin = Time::from_frames(tf + dir * m * k as i64, info.rate);
            let Some(t) = self.transport.map_ahead(t_lin) else { break };
            let f = t.frame(info.rate);
            match frames.last_mut() {
                Some(last) if last.1 == f => last.0 = k,
                _ => frames.push((k, f)),
            }
        }
        // Drop work for frames that left the plan (behind the playhead, or before a seek) first,
        // so the queue measured below is only work that's still wanted.
        // Frames ahead of the playhead stay even when the depth shrinks for a moment.
        let mut stale = std::mem::take(&mut self.drop_list);
        stale.clear();
        let reach = (MAX_DEPTH as i64) * m;
        // The request a decoder is working on right now (the oldest one out).
        let front = self.reqs.keys().min().copied();
        for (id, j) in &self.jobs {
            if j.kind == Kind::Preview || j.state == JobState::Rendering {
                continue;
            }
            let ours = j.key.target == target && j.key.scale == scale;
            if ours && frames.iter().any(|&(_, f)| f == j.key.frame) {
                continue;
            }
            // A frame that just went late while its decode is under way: let it finish and
            // show it (late beats stale). Cancelling it threw the decoder's work away, and when
            // decoding is slow (just after a seek, a busy CPU) every request went late before
            // it finished, so nothing ever came back and the picture froze.
            let behind = (tf - j.key.frame) * dir;
            if j.key.target == target
                && j.state == JobState::Decoding
                && (0..=KEEP_LATE * m).contains(&behind)
                && front.is_some_and(|r| j.needs.iter().any(|n| n.req == Some(r) && n.result.is_none()))
            {
                self.wanted.push((j.key, j.kind));
                continue;
            }
            // Started before the auto preview resolution stepped down: let it finish (its
            // decode is most of the work) instead of starting the frame over.
            if j.key.target == target && self.above_on_ladder(j.key.scale) && frames.iter().any(|&(_, f)| f == j.key.frame) {
                self.wanted.push((j.key, j.kind));
                continue;
            }
            let ahead = (j.key.frame - tf) * dir;
            let t = Time::from_frames(j.key.frame, info.rate);
            if ours && ahead > 0 && ahead <= reach && self.transport.map_ahead(t) == Some(t) {
                self.wanted.push((j.key, j.kind));
                continue;
            }
            stale.push(*id);
        }
        for &id in &stale {
            self.drop_job(id);
        }
        stale.clear();
        self.drop_list = stale;
        self.flush_cancels();
        let has_job = |c: &Self, f: i64| {
            let key = FrameKey { target, frame: f, scale };
            c.job_index.contains_key(&(key, kind))
                || (kind == Kind::Fast && c.job_index.contains_key(&(key, Kind::Exact)))
                // Started at a scale auto preview resolution has left since: still on its way.
                || c.ladder_job(target, f, kind)
        };
        // Decoders finish in request order, so a new request goes after the furthest frame
        // already on its way; a nearer one would come back after it, too late.
        let frontier = frames.iter().rposition(|&(_, f)| has_job(self, f));
        let orphans = self.running_orphans(now);
        let mut inflight = self
            .jobs
            .values()
            .filter(|j| j.kind != Kind::Preview && j.state != JobState::Rendering && (j.key.frame - tf) * dir >= 0)
            .count();
        for (i, &(k, f)) in frames.iter().enumerate() {
            let key = FrameKey { target, frame: f, scale };
            if !self.known(key, kind) {
                if frontier.is_some_and(|fr| i < fr) || inflight >= cap {
                    continue;
                }
                // Pacing evens out several workers finishing in clumps. One decoder playing a
                // clip in order is the opposite case: it should always have the next frame
                // queued behind the one it's decoding, or it idles for a round trip per frame.
                if par > 1 && inflight >= par && now.saturating_sub(self.last_start) < pace {
                    continue;
                }
                // Only start frames that can be composited before their display time is over.
                let window_end = first_end + wall_step * k as u32;
                if self.predicted(self.reqs.len() + orphans) > window_end {
                    continue;
                }
            }
            if self.ladder_job(target, f, kind) {
                continue;
            }
            let prio = if k == 0 { Priority::Now } else { Priority::Soon };
            if self.ensure(target, f, kind, prio, scale) == State::Started {
                inflight += 1;
                self.last_start = now;
            }
        }
        self.plan_frames = frames;
    }

    fn plan_paused(&mut self, target: Target, info: Info) {
        let tf = self.target_frame();
        let scale = self.paused_scale;
        if self.ensure(target, tf, Kind::Exact, Priority::Now, scale) == State::Ready {
            // Frame-step neighbours, decoded while idle.
            let last = self.transport.last_frame().frame(info.rate);
            for f in [tf + 1, tf - 1] {
                if f >= 0 && f <= last {
                    self.ensure(target, f, Kind::Exact, Priority::Background, scale);
                }
            }
        }
    }

    /// One fast job in flight at a time; positions passed over while it decodes are never
    /// requested. Exact cached frames show instantly.
    fn plan_scrub(&mut self, target: Target) {
        let tf = self.target_frame();
        let scale = self.play_scale;
        for sc in [scale, self.paused_scale, scale | INEXACT] {
            if self.check_cache(FrameKey { target, frame: tf, scale: sc }, Kind::Fast).is_ok() {
                return;
            }
        }
        if let Some(id) = self.scrub_job {
            if let Some(j) = self.jobs.get(&id) {
                self.wanted.push((j.key, j.kind));
                return;
            }
            self.scrub_job = None;
        }
        let st = self.ensure(target, tf, Kind::Fast, Priority::Now, scale);
        if matches!(st, State::Started | State::Pending) {
            let key = FrameKey { target, frame: tf, scale };
            self.scrub_job = self.job_index.get(&(key, Kind::Fast)).or_else(|| self.job_index.get(&(key, Kind::Exact))).copied();
        }
    }

    // -----------------------------------------------------------------------------------------
    // Presentation
    // -----------------------------------------------------------------------------------------

    fn is_showing(&self, frame: i64, scale: u16) -> bool {
        self.shown.as_ref().is_some_and(|s| {
            Some(s.target) == self.target && s.frame == frame && s.scale == scale && s.exact && s.rev == self.rev
        })
    }

    /// True when `f` would be newer on screen than what's shown, in the play direction.
    fn newer_than_shown(&self, f: i64, dir: i64) -> bool {
        match &self.shown {
            Some(s) if Some(s.target) == self.target && s.rev == self.rev => (f - s.frame) * dir > 0 || (f == s.frame && !s.exact),
            _ => true,
        }
    }

    fn present(&mut self, frame: i64, scale: u16, out: O, exact: bool) {
        let (Some(target), Some(info)) = (self.target, self.info) else { return };
        let now = self.now();
        let time = Time::from_frames(frame, info.rate);
        self.shown = Some(Shown { target, frame, scale, exact, rev: self.rev });
        if self.last_target == Some(frame) {
            self.last_target_shown = true;
        }
        self.stats.on_present(now);
        let revision = self.project.as_ref().map(|p| p.revision).unwrap_or(0);
        self.publish.lock().latest = Some(Presented { frame: out, time, exact, revision });
        if let Some(cb) = &self.on_present {
            cb();
        }
    }

    /// A finished render: put it on screen if it's what should be there.
    fn offer(&mut self, key: FrameKey, out: O, exact: bool) {
        if Some(key.target) != self.target {
            return;
        }
        let tf = self.target_frame();
        if self.is_showing(tf, self.cur_scale()) {
            return;
        }
        let ok = match self.transport.mode() {
            Mode::Playing => {
                let dir = self.dir();
                (tf - key.frame) * dir >= 0 && self.newer_than_shown(key.frame, dir)
            }
            Mode::Paused => key.frame == tf,
            Mode::Scrubbing => true,
        };
        if ok {
            self.present(key.frame, key.scale, out, exact);
        }
    }

    fn shown_is(&self, frame: i64, scale: u16) -> bool {
        self.shown.as_ref().is_some_and(|s| {
            Some(s.target) == self.target && s.frame == frame && s.scale == scale && s.rev == self.rev
        })
    }

    /// Show the best cached frame for the playhead: the target itself at the preferred scale,
    /// else at the other scale, else (scrub, fast shuttle) its keyframe stand-in. While playing,
    /// fall back to the newest cached frame between what's shown and the target (late beats
    /// stale).
    fn present_best(&mut self) {
        let Some(target) = self.target else { return };
        let tf = self.target_frame();
        let mode = self.transport.mode();
        let (s1, s2) = match mode {
            Mode::Paused => (self.paused_scale, self.auto_scale),
            Mode::Playing => (self.auto_scale, self.paused_scale),
            Mode::Scrubbing => (self.play_scale, self.paused_scale),
        };
        let speed = self.transport.speed().abs();
        let fast = mode == Mode::Scrubbing || (mode == Mode::Playing && speed >= FAST_SHUTTLE);
        let scales = [s1, s2, s1 | INEXACT];
        let n = if fast { 3 } else { 2 };
        let (dir, lim) = if mode == Mode::Playing { (self.dir(), (speed.ceil() as i64 * 4).max(8)) } else { (1, 1) };
        for i in 0..lim {
            let f = tf - dir * i;
            if i > 0 && !self.newer_than_shown(f, dir) {
                break;
            }
            for &sc in &scales[..n] {
                if self.shown_is(f, sc) {
                    return;
                }
                if let Some(o) = self.cache.peek(&FrameKey { target, frame: f, scale: sc }, self.rev).cloned() {
                    self.stats.s.cache_hits += 1;
                    self.present(f, sc, o, sc & INEXACT == 0);
                    return;
                }
            }
        }
    }

    // -----------------------------------------------------------------------------------------
    // Render previews
    // -----------------------------------------------------------------------------------------

    fn queue_previews(&mut self, range: Option<TimeRange>) {
        let (Some(Target::Sequence(seq)), Some(info)) = (self.target, self.info) else { return };
        let total = if info.duration <= Time::ZERO { 0 } else { (info.duration - Time(1)).frame(info.rate) + 1 };
        let ranges = match range {
            Some(r) => vec![r],
            None => frames_to_ranges(&self.heavy, info.rate),
        };
        for r in ranges {
            if r.is_empty() {
                continue;
            }
            let a = r.start.frame(info.rate).max(0);
            let b = ((r.end - Time(1)).frame(info.rate) + 1).min(total);
            if b > a {
                self.preview_queue.push_back((seq, a, b));
            }
        }
    }

    fn start_next_preview(&mut self) {
        while let Some((seq, a, b)) = self.preview_queue.pop_front() {
            let Some(enc) = self.encoders.clone() else {
                self.preview_queue.clear();
                return;
            };
            let Some(p) = self.project.clone() else { return };
            let Some(s) = p.sequence(seq) else { continue };
            let (w, h, rate) = (s.settings.width, s.settings.height, s.settings.rate);
            // Skip ranges that already play from previews.
            let mut all = true;
            for f in a..b {
                let target = Target::Sequence(seq);
                match self.prepare(target, f, Kind::Preview, 1000) {
                    Some(pp) if self.previews.lookup(seq, rate, f, pp.fp).is_some() => {}
                    _ => {
                        all = false;
                        break;
                    }
                }
            }
            if all {
                continue;
            }
            let Some((id, path)) = self.previews.alloc(enc.extension()) else { return };
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(e) = enc.create(&path, w, h, rate) {
                self.preview_run = Some(PreviewRun {
                    id,
                    seq,
                    rate,
                    start: a,
                    end: b,
                    next_plan: a,
                    next_push: a,
                    in_flight: 0,
                    done: BTreeMap::new(),
                    encoder: Some(e),
                    path,
                    width: w,
                    height: h,
                    hashes: Vec::with_capacity((b - a) as usize),
                });
                return;
            }
        }
    }

    fn plan_previews(&mut self) {
        if self.preview_run.is_none() {
            self.start_next_preview();
        }
        loop {
            let Some(run) = &self.preview_run else { return };
            if run.next_plan >= run.end || run.in_flight >= PREVIEW_AHEAD {
                return;
            }
            let (seq, f) = (run.seq, run.next_plan);
            let target = Target::Sequence(seq);
            let Some(p) = self.prepare(target, f, Kind::Preview, 1000) else {
                self.fail_preview();
                return;
            };
            let fp = p.fp;
            self.start_job(FrameKey { target, frame: f, scale: 1000 }, Kind::Preview, Priority::Background, p);
            let run = self.preview_run.as_mut().unwrap();
            run.hashes.push(fp);
            run.next_plan += 1;
            run.in_flight += 1;
        }
    }

    fn preview_frame_done(&mut self, frame: i64, result: Result<O, String>) {
        let Some(run) = self.preview_run.as_mut() else { return };
        if frame < run.start || frame >= run.end {
            return;
        }
        run.in_flight = run.in_flight.saturating_sub(1);
        run.done.insert(frame, result);
        let mut failed = false;
        while let Some(r) = run.done.remove(&run.next_push) {
            match r {
                Ok(o) => {
                    if run.encoder.as_mut().is_none_or(|e| e.push(&o).is_err()) {
                        failed = true;
                        break;
                    }
                }
                Err(_) => {
                    failed = true;
                    break;
                }
            }
            run.next_push += 1;
        }
        if failed {
            self.fail_preview();
            return;
        }
        if run.next_push == run.end {
            let run = self.preview_run.take().unwrap();
            let seg = PreviewSegment {
                id: run.id,
                sequence: run.seq,
                rate: run.rate,
                start_frame: run.start,
                width: run.width,
                height: run.height,
                path: run.path.to_string_lossy().into_owned(),
                hashes: run.hashes,
            };
            let enc = run.encoder.expect("encoder present until finish");
            let tx = self.internal_tx.clone();
            std::thread::Builder::new()
                .name("razor-preview-finish".into())
                .spawn(move || {
                    let result = enc.finish().map_err(|e| format!("{e:#}"));
                    let _ = tx.send(Internal::PreviewDone { seg, result });
                })
                .expect("spawn preview finisher");
        }
    }

    fn fail_preview(&mut self) {
        let Some(run) = self.preview_run.take() else { return };
        drop(run.encoder);
        let _ = std::fs::remove_file(&run.path);
        let ids: Vec<u64> = self.jobs.iter().filter(|(_, j)| j.kind == Kind::Preview).map(|(id, _)| *id).collect();
        for id in ids {
            self.drop_job(id);
        }
        self.flush_cancels();
    }

    fn bar_pending(&self) -> bool {
        !self.previews.segments().is_empty() && self.previews.checked_rev != Some(self.rev)
    }

    /// Re-check render-preview frames against the current project, a few per tick.
    fn check_bar(&mut self) {
        if self.transport.playing() || !self.bar_pending() {
            return;
        }
        for _ in 0..BAR_CHECK_PER_TICK {
            let Some((si, k, frame)) = self.previews.frame_at(self.bar_cursor) else {
                self.previews.checked_rev = Some(self.rev);
                self.bar_cursor = 0;
                self.rendered_dirty = true;
                return;
            };
            let (seq, hash) = {
                let s = self.previews.segment(si);
                (s.sequence, s.hashes[k])
            };
            let ok = self.prepare(Target::Sequence(seq), frame, Kind::Preview, 1000).is_some_and(|p| p.fp == hash);
            self.previews.set_valid(si, k, ok);
            self.bar_cursor += 1;
        }
    }

    // -----------------------------------------------------------------------------------------
    // Publishing
    // -----------------------------------------------------------------------------------------

    fn publish(&mut self, now: Duration) {
        let fps = self.stats.fps(now);
        let rate = self.info.map(|i| i.rate).unwrap_or_default();
        {
            let s = &mut self.stats.s;
            s.fps = if self.transport.playing() { fps } else { 0.0 };
            s.cache_frames = self.cache.len();
            s.cache_mb = self.cache.bytes() as f32 / (1024.0 * 1024.0);
            s.decodes_in_flight = self.reqs.len();
            s.renders_in_flight = self.renders_display + self.renders_preview;
            s.clock = self.clock.source();
            s.speed = self.transport.speed();
            s.preview_scale = self.auto_scale as f32 / 1000.0;
            s.preview_progress = self
                .preview_run
                .as_ref()
                .map(|r| (r.next_push - r.start) as f32 / (r.end - r.start).max(1) as f32);
        }
        let heavy = self.heavy_dirty.then(|| frames_to_ranges(&self.heavy, rate));
        self.heavy_dirty = false;
        let rendered = if self.rendered_dirty {
            self.rendered_dirty = false;
            Some(match self.target {
                Some(Target::Sequence(seq)) => frames_to_ranges(&self.previews.rendered_frames(seq, rate), rate),
                _ => Vec::new(),
            })
        } else {
            None
        };
        let mut p = self.publish.lock();
        p.playhead = self.transport.pos();
        p.mode = self.transport.mode();
        p.speed = self.transport.speed();
        p.duration = self.transport.duration();
        p.rate = rate;
        p.looping = self.transport.looping();
        p.stats = self.stats.s.clone();
        if let Some(h) = heavy {
            p.heavy = h;
        }
        if let Some(r) = rendered {
            p.rendered = r;
        }
    }
}
