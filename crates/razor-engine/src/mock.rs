//! Test doubles for the engine's traits: a manual clock, a simulated decode pool on that clock,
//! a threaded decode pool with real sleeps, an audio output with a sample clock, a recording
//! compositor and a recording preview encoder. The engine's tests run on these; razor-app can
//! use them to test its panels without FFmpeg or a GPU. None of them pretend to decode or draw.

use crate::*;
use crossbeam_channel::{Sender, unbounded};
use parking_lot::Mutex;
use razor_core::*;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

// ---------------------------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------------------------

/// A clock that only moves when told to.
#[derive(Default)]
pub struct ManualTime {
    now: Mutex<Duration>,
}

impl ManualTime {
    pub fn new() -> ManualTime {
        ManualTime::default()
    }
    pub fn advance(&self, d: Duration) {
        *self.now.lock() += d;
    }
    pub fn set(&self, d: Duration) {
        *self.now.lock() = d;
    }
}

impl TimeSource for ManualTime {
    fn now(&self) -> Duration {
        *self.now.lock()
    }
}

// ---------------------------------------------------------------------------------------------
// Decode
// ---------------------------------------------------------------------------------------------

/// What a mock decode "produced": the request it answers.
#[derive(Debug)]
pub struct MockDecoded {
    pub path: Arc<str>,
    pub media: Option<MediaId>,
    pub requested: Time,
    pub pts: Time,
    pub mode: DecodeMode,
}

pub type MockFrame = Arc<MockDecoded>;

/// Fast mode lands on the keyframe at or before the request (GOP of `keyframe`).
fn decode_mock(req: &DecodeRequest, keyframe: Time) -> DecodedFrame<MockFrame> {
    let (pts, exact) = match req.mode {
        DecodeMode::Accurate => (req.time, true),
        DecodeMode::Fast => {
            let k = Time(req.time.0.div_euclid(keyframe.0.max(1)) * keyframe.0.max(1));
            (k, k == req.time)
        }
    };
    DecodedFrame {
        frame: Arc::new(MockDecoded { path: req.path.clone(), media: req.media, requested: req.time, pts, mode: req.mode }),
        pts,
        exact,
    }
}

struct SimJob {
    req: DecodeRequest,
    reply: Sender<DecodeResult<MockFrame>>,
}

struct SimInner {
    workers: Vec<Option<(Duration, SimJob)>>,
    queue: Vec<SimJob>,
    accurate: Duration,
    fast: Duration,
    keyframe: Time,
    submitted: Vec<DecodeRequest>,
    cancelled: Vec<RequestId>,
    delivered: Vec<RequestId>,
}

/// A decode pool of `workers` threads simulated on a `TimeSource`: each request takes a fixed
/// latency on one worker, queued by priority then submission order. Call `pump` after moving
/// the clock to deliver finished results.
pub struct SimDecoder {
    time: Arc<dyn TimeSource>,
    inner: Mutex<SimInner>,
}

impl SimDecoder {
    pub fn new<T: TimeSource + 'static>(time: Arc<T>, workers: usize, accurate: Duration, fast: Duration) -> Arc<SimDecoder> {
        Arc::new(SimDecoder {
            time,
            inner: Mutex::new(SimInner {
                workers: (0..workers.max(1)).map(|_| None).collect(),
                queue: Vec::new(),
                accurate,
                fast,
                keyframe: Time::from_frames(12, Rate::FPS_30),
                submitted: Vec::new(),
                cancelled: Vec::new(),
                delivered: Vec::new(),
            }),
        })
    }

    pub fn set_latency(&self, accurate: Duration, fast: Duration) {
        let mut g = self.inner.lock();
        g.accurate = accurate;
        g.fast = fast;
    }

    fn step(g: &mut SimInner, now: Duration) -> bool {
        let mut progressed = false;
        for w in g.workers.iter_mut() {
            if w.as_ref().is_some_and(|(t, _)| *t <= now) {
                let (_, job) = w.take().unwrap();
                let r = decode_mock(&job.req, g.keyframe);
                g.delivered.push(job.req.id);
                let _ = job.reply.send(DecodeResult { id: job.req.id, result: Ok(r) });
                progressed = true;
            }
        }
        for i in 0..g.workers.len() {
            if g.workers[i].is_none() && !g.queue.is_empty() {
                let j = (0..g.queue.len()).min_by_key(|&j| (g.queue[j].req.priority, g.queue[j].req.id)).unwrap();
                let job = g.queue.remove(j);
                let lat = if job.req.mode == DecodeMode::Fast { g.fast } else { g.accurate };
                g.workers[i] = Some((now + lat, job));
                progressed = true;
            }
        }
        progressed
    }

    /// Deliver everything finished by now and start queued work on free workers.
    pub fn pump(&self) {
        let now = self.time.now();
        let mut g = self.inner.lock();
        while SimDecoder::step(&mut g, now) {}
    }

    pub fn submitted(&self) -> Vec<DecodeRequest> {
        self.inner.lock().submitted.clone()
    }
    pub fn cancelled(&self) -> Vec<RequestId> {
        self.inner.lock().cancelled.clone()
    }
    pub fn delivered(&self) -> Vec<RequestId> {
        self.inner.lock().delivered.clone()
    }
    /// Requests queued or running.
    pub fn outstanding(&self) -> Vec<RequestId> {
        let g = self.inner.lock();
        g.queue.iter().map(|j| j.req.id).chain(g.workers.iter().flatten().map(|(_, j)| j.req.id)).collect()
    }
}

impl DecodeService for SimDecoder {
    type Frame = MockFrame;
    fn submit(&self, req: DecodeRequest, reply: &Sender<DecodeResult<MockFrame>>) {
        let now = self.time.now();
        let mut g = self.inner.lock();
        g.submitted.push(req.clone());
        g.queue.push(SimJob { req, reply: reply.clone() });
        SimDecoder::step(&mut g, now);
    }
    fn cancel(&self, ids: &[RequestId]) {
        let mut g = self.inner.lock();
        g.queue.retain(|j| !ids.contains(&j.req.id));
        g.cancelled.extend_from_slice(ids);
    }
}

/// A real decode pool: `workers` threads that sleep `latency` per request.
pub struct ThreadDecoder {
    tx: Sender<SimJob>,
    cancelled: Arc<Mutex<HashSet<RequestId>>>,
    submitted: AtomicUsize,
}

impl ThreadDecoder {
    pub fn new(workers: usize, latency: Duration) -> Arc<ThreadDecoder> {
        let (tx, rx) = unbounded::<SimJob>();
        let cancelled = Arc::new(Mutex::new(HashSet::new()));
        for _ in 0..workers.max(1) {
            let rx = rx.clone();
            let cancelled = cancelled.clone();
            std::thread::spawn(move || {
                while let Ok(job) = rx.recv() {
                    if cancelled.lock().remove(&job.req.id) {
                        continue;
                    }
                    std::thread::sleep(latency);
                    let r = decode_mock(&job.req, Time::from_frames(12, Rate::FPS_30));
                    let _ = job.reply.send(DecodeResult { id: job.req.id, result: Ok(r) });
                }
            });
        }
        Arc::new(ThreadDecoder { tx, cancelled, submitted: AtomicUsize::new(0) })
    }
    pub fn submitted(&self) -> usize {
        self.submitted.load(Ordering::Relaxed)
    }
}

impl DecodeService for ThreadDecoder {
    type Frame = MockFrame;
    fn submit(&self, req: DecodeRequest, reply: &Sender<DecodeResult<MockFrame>>) {
        self.submitted.fetch_add(1, Ordering::Relaxed);
        let _ = self.tx.send(SimJob { req, reply: reply.clone() });
    }
    fn cancel(&self, ids: &[RequestId]) {
        self.cancelled.lock().extend(ids.iter().copied());
    }
}

// ---------------------------------------------------------------------------------------------
// Audio
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct AudioSt {
    playing: bool,
    from: Time,
    speed: f64,
    started: Duration,
    stalled: Option<Time>,
    nudge: Time,
    plays: Vec<(Time, f64)>,
    stops: usize,
    programs: usize,
}

/// An audio output whose sample clock runs on a `TimeSource`, with output latency before the
/// first sample is heard. Plays speeds up to `max_speed` (2.0 by default).
pub struct SimAudio {
    time: Arc<dyn TimeSource>,
    latency: Duration,
    max_speed: Mutex<f64>,
    st: Mutex<AudioSt>,
}

impl SimAudio {
    pub fn new<T: TimeSource + 'static>(time: Arc<T>, latency: Duration) -> SimAudio {
        SimAudio { time, latency, max_speed: Mutex::new(2.0), st: Mutex::new(AudioSt::default()) }
    }
    pub fn set_max_speed(&self, s: f64) {
        *self.max_speed.lock() = s;
    }
    fn pos(&self, st: &AudioSt) -> Option<Time> {
        if !st.playing {
            return None;
        }
        if let Some(p) = st.stalled {
            return Some(p);
        }
        let el = self.time.now().checked_sub(st.started)?.checked_sub(self.latency)?;
        Some(st.from + crate::clock::dur_to_time(el).scale(st.speed) + st.nudge)
    }
    /// Freeze the reported position (a device hiccup).
    pub fn set_stalled(&self, on: bool) {
        let mut st = self.st.lock();
        st.stalled = if on { self.pos(&st) } else { None };
    }
    /// Shift the reported position (jitter).
    pub fn nudge(&self, d: Time) {
        self.st.lock().nudge += d;
    }
    /// Every `play` call: (from, speed).
    pub fn plays(&self) -> Vec<(Time, f64)> {
        self.st.lock().plays.clone()
    }
    pub fn stops(&self) -> usize {
        self.st.lock().stops
    }
    pub fn programs(&self) -> usize {
        self.st.lock().programs
    }
    pub fn is_playing(&self) -> bool {
        self.st.lock().playing
    }
}

impl AudioOut for SimAudio {
    fn set_program(&self, _program: AudioProgram) {
        self.st.lock().programs += 1;
    }
    fn play(&self, from: Time, speed: f64) -> bool {
        let mut st = self.st.lock();
        st.plays.push((from, speed));
        if speed.abs() > *self.max_speed.lock() {
            st.playing = false;
            return false;
        }
        st.playing = true;
        st.from = from;
        st.speed = speed;
        st.started = self.time.now();
        st.stalled = None;
        st.nudge = Time::ZERO;
        true
    }
    fn stop(&self) {
        let mut st = self.st.lock();
        st.playing = false;
        st.stops += 1;
    }
    fn position(&self) -> Option<Time> {
        let st = self.st.lock();
        self.pos(&st)
    }
}

// ---------------------------------------------------------------------------------------------
// Compositor
// ---------------------------------------------------------------------------------------------

/// One input a mock composite was made from.
#[derive(Clone, Debug, PartialEq)]
pub struct MockLayer {
    pub media: Option<MediaId>,
    /// The graph's time for the layer, or the requested time for single frames.
    pub time: Time,
    /// Decoded frame time; None when the frame was missing.
    pub pts: Option<Time>,
    pub exact: bool,
    pub path: Option<String>,
}

/// A "rendered frame": a record of what went into it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MockOutput {
    /// Graph time (sequence frames) or requested time (single frames).
    pub time: Time,
    pub scale: f32,
    pub width: u32,
    pub height: u32,
    pub single: bool,
    pub layers: Vec<MockLayer>,
    pub bytes: usize,
}

impl FrameHandle for Arc<MockOutput> {
    fn byte_size(&self) -> usize {
        self.bytes
    }
}

/// Records what it was asked to draw. `delay` sleeps per frame (threaded tests).
pub struct MockCompositor {
    pub renders: Arc<AtomicUsize>,
    pub singles: Arc<AtomicUsize>,
    pub delay: Duration,
    /// Bytes each output claims (for cache budget tests).
    pub bytes: usize,
}

impl Default for MockCompositor {
    fn default() -> Self {
        MockCompositor { renders: Arc::default(), singles: Arc::default(), delay: Duration::ZERO, bytes: 1 << 20 }
    }
}

impl Compositor for MockCompositor {
    type Input = MockFrame;
    type Output = Arc<MockOutput>;

    fn render(&mut self, graph: &FrameGraph, frames: &FrameSet<MockFrame>, scale: f32) -> anyhow::Result<Arc<MockOutput>> {
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        self.renders.fetch_add(1, Ordering::Relaxed);
        let mut layers = Vec::new();
        crate::fingerprint::for_each_media(graph, |media, time, _| {
            let d = frames.get(media, time);
            layers.push(MockLayer {
                media: Some(media),
                time,
                pts: d.map(|d| d.pts),
                exact: d.is_some_and(|d| d.exact),
                path: d.map(|d| d.frame.path.to_string()),
            });
        });
        Ok(Arc::new(MockOutput {
            time: graph.time,
            scale,
            width: (graph.width as f32 * scale).round() as u32,
            height: (graph.height as f32 * scale).round() as u32,
            single: false,
            layers,
            bytes: self.bytes,
        }))
    }

    fn render_single(&mut self, frame: Option<&DecodedFrame<MockFrame>>, width: u32, height: u32) -> anyhow::Result<Arc<MockOutput>> {
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        self.singles.fetch_add(1, Ordering::Relaxed);
        Ok(Arc::new(MockOutput {
            time: frame.map(|d| d.frame.requested).unwrap_or_default(),
            scale: 0.0,
            width,
            height,
            single: true,
            layers: frame
                .map(|d| MockLayer {
                    media: d.frame.media,
                    time: d.frame.requested,
                    pts: Some(d.pts),
                    exact: d.exact,
                    path: Some(d.frame.path.to_string()),
                })
                .into_iter()
                .collect(),
            bytes: self.bytes,
        }))
    }
}

// ---------------------------------------------------------------------------------------------
// Preview encoder
// ---------------------------------------------------------------------------------------------

/// A finished mock preview file: its path and the frame times pushed into it.
pub type EncodedLog = Arc<Mutex<Vec<(PathBuf, Vec<Time>)>>>;

/// Writes a small placeholder file per preview and logs the frames pushed into it.
#[derive(Default)]
pub struct MockEncoderFactory {
    pub log: EncodedLog,
}

struct MockEncoder {
    path: PathBuf,
    frames: Vec<Time>,
    log: EncodedLog,
}

impl PreviewEncoderFactory<Arc<MockOutput>> for MockEncoderFactory {
    fn create(&self, path: &std::path::Path, _w: u32, _h: u32, _rate: Rate) -> anyhow::Result<Box<dyn PreviewEncoder<Arc<MockOutput>>>> {
        std::fs::write(path, b"razor mock preview")?;
        Ok(Box::new(MockEncoder { path: path.to_path_buf(), frames: Vec::new(), log: self.log.clone() }))
    }
}

impl PreviewEncoder<Arc<MockOutput>> for MockEncoder {
    fn push(&mut self, frame: &Arc<MockOutput>) -> anyhow::Result<()> {
        self.frames.push(frame.time);
        Ok(())
    }
    fn finish(self: Box<Self>) -> anyhow::Result<()> {
        let s: Vec<i64> = self.frames.iter().map(|t| t.0).collect();
        std::fs::write(&self.path, serde_json::to_string(&s)?)?;
        self.log.lock().push((self.path, self.frames));
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Projects
// ---------------------------------------------------------------------------------------------

/// A video file in the bin (nothing on disk): `secs` long at `rate`, 1080x1920, one audio stream.
pub fn add_test_media(p: &mut Project, name: &str, secs: f64, rate: Rate) -> MediaId {
    let id: MediaId = p.alloc();
    p.media.push(MediaItem {
        id,
        path: format!(r"F:\Space\Razor\TestMedia\engine\{name}.mp4"),
        name: name.into(),
        bin: None,
        info: MediaInfo {
            kind: MediaKind::Video,
            duration: Time::from_secs(secs),
            video: Some(VideoInfo { width: 1080, height: 1920, rate, codec: "h264".into(), ..Default::default() }),
            audio: vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }],
            container: "mp4".into(),
            creation_time: None,
            timecode: None,
            file_size: 1_000_000,
        },
        proxy: None,
        label: Label::None,
        rating: Rating::None,
        notes: String::new(),
        analysis: Default::default(),
        offline: false,
        markers: Vec::new(),
        audio_role: None,
    });
    id
}

/// A project with `n` 10-second clips, each cut to 2 seconds and laid back to back on V1 of
/// the default 30 fps sequence (clip k covers k*2 to k*2+2 s). Cache dir is a test folder.
pub fn test_project(n: usize) -> (Project, Vec<MediaId>, SequenceId) {
    let mut p = Project::new("Engine Test");
    p.settings.cache_dir = test_dir("cache").to_string_lossy().into_owned();
    let seq = p.active_sequence.unwrap();
    let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
    let mut media = Vec::new();
    for k in 0..n {
        let m = add_test_media(&mut p, &format!("Clip {}", k + 1), 10.0, Rate::FPS_30);
        p.add_clip(seq, m, Some(TimeRange::at(Time::ZERO, Time::from_secs(2.0))), Time::from_secs(2.0 * k as f64), Some(v1), None, razor_core::ops::PlaceMode::Overwrite)
            .expect("place clip");
        media.push(m);
    }
    (p, media, seq)
}

/// A scratch folder for tests, under the build directory (never C:).
pub fn test_dir(name: &str) -> PathBuf {
    let base = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("razor-engine-tests").join(name)
}
