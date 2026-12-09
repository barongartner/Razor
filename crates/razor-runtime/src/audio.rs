//! Sound: razor-audio's `AudioProvider` on razor-media's `AudioDecoder`, and the engine's
//! `AudioOut` on razor-audio's `AudioOutput`.
//!
//! `MediaAudio` (the provider):
//! - Media sources read the original file (the proxy only when the original is offline; a
//!   proxy keeps the audio streams in order after its one video stream).
//! - Decoders are kept per (media, stream) and opened at the rate and channel count the mixer
//!   asks for, so FFmpeg resamples. A read that continues where the last one stopped never
//!   seeks. When two places in one file sound at once (a cut with a crossfade, the same clip on
//!   two tracks) a second decoder opens instead of seeking back and forth every block (at most
//!   `MAX_DECODERS_PER_STREAM`).
//! - Nested sequences render through a child `Mixer` per nested sequence, with this provider
//!   underneath, so nesting recurses (cycles and depth past 8 read as silence).
//! - Files that fail to open read as silence until the next project revision.
//!
//! `ProgramAudio` (the engine's `AudioOut`):
//! - `set_program` resolves the sequence's whole `AudioGraph` (or a one-clip graph for the
//!   source monitor) and loads it only when it changed, so the mixer keeps its state.
//! - `play` starts the output; speeds above razor-audio's `MAX_SHUTTLE_AUDIO` (8x) return false
//!   so the engine runs on the wall clock.
//! - `position` is None until the first sample of the current `play` is audible, and while
//!   stopped.
//!
//! `AudioPort` (one per engine): the program and source monitors share one `ProgramAudio`, so
//! one device stream and one mixer thread serve both. The engine that plays (or scrubs) last
//! owns the output; a port remembers its engine's program and loads it when it takes over.
//! A port that lost the output reports no position (its engine falls back to the wall clock)
//! and its `stop` leaves the new owner alone.

use crossbeam_channel::{Sender, unbounded};
use parking_lot::{Mutex, RwLock};
use razor_audio::output::MAX_SHUTTLE_AUDIO;
use razor_audio::{AudioOutput, AudioProvider, Mixer, OutputConfig};
use razor_core::{
    AudioGraph, AudioSegment, AudioSource, AudioTrackMix, ItemId, MediaId, Project, SequenceId, Speed, Time, TimeRange, TrackId,
    resolve_audio,
};
use razor_engine::{AudioOut, AudioProgram};
use razor_media::AudioDecoder;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Open decoders allowed on one (media, stream) at once.
pub const MAX_DECODERS_PER_STREAM: usize = 3;
/// Nesting deeper than this reads as silence (razor-core resolves frames to the same depth).
pub const MAX_NEST_DEPTH: usize = 8;
/// A decoder read within this long counts as busy streaming another part of the file.
const BUSY: Duration = Duration::from_millis(250);
/// How far ahead of the play position `play` opens decoders on a helper thread.
const PREWARM_AHEAD: Time = Time(705_600_000 * 8);

struct Slot {
    dec: AudioDecoder,
    path: String,
    stream: u32,
    rate: u32,
    channels: u16,
    /// Sample index (at `rate`) the next read returns.
    next: i64,
    /// Last read (None: opened ahead of time, never read).
    used: Option<Instant>,
}

#[derive(Default)]
struct Streams {
    slots: Vec<Slot>,
    /// Path that failed to open at this project revision.
    failed: Option<(String, u64)>,
}

struct Nested {
    mixer: Mixer,
    rate: u32,
    channels: u16,
    /// Project revision counter the graph came from.
    rev: u64,
}

/// Counters for tests and the debug overlay.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioStats {
    pub opens: u64,
    pub seeks: u64,
    pub reads: u64,
    pub failures: u64,
}

#[derive(Default)]
struct Counters {
    opens: AtomicU64,
    seeks: AtomicU64,
    reads: AtomicU64,
    failures: AtomicU64,
}

thread_local! {
    /// Nested sequences being rendered on this thread (cycle and depth guard).
    static NESTING: RefCell<Vec<SequenceId>> = const { RefCell::new(Vec::new()) };
}

/// Source audio for the mixer, decoded from the project's media files.
pub struct MediaAudio {
    project: RwLock<Option<(Arc<Project>, u64)>>,
    rev: AtomicU64,
    streams: Mutex<HashMap<(MediaId, u32), Arc<Mutex<Streams>>>>,
    nested: Mutex<HashMap<SequenceId, Arc<Mutex<Nested>>>>,
    counters: Counters,
    /// Enhance Speech / Isolate Voice: razor-enhance's cache reader, once the app says where
    /// the cache is (`set_ai_audio_cache`).
    ai: Mutex<Option<razor_enhance::Substitute>>,
    /// Blocks played as the original because their AI audio isn't rendered yet.
    ai_pending: AtomicU64,
}

impl Default for MediaAudio {
    fn default() -> Self {
        MediaAudio {
            project: RwLock::new(None),
            rev: AtomicU64::new(0),
            streams: Mutex::new(HashMap::new()),
            nested: Mutex::new(HashMap::new()),
            counters: Counters::default(),
            ai: Mutex::new(None),
            ai_pending: AtomicU64::new(0),
        }
    }
}

impl MediaAudio {
    pub fn new() -> Arc<MediaAudio> {
        // Extra audio effects (pitch, multiband, sidechain ducking, ...) for every mixer.
        razor_audio_extra::install();
        Arc::new(MediaAudio::default())
    }

    /// The project media paths and nested sequences come from. Cheap when it's the same Arc.
    pub fn set_project(&self, p: Arc<Project>) {
        let mut g = self.project.write();
        if g.as_ref().is_some_and(|(old, _)| Arc::ptr_eq(old, &p)) {
            return;
        }
        let rev = self.rev.fetch_add(1, Ordering::Relaxed) + 1;
        *g = Some((p, rev));
    }

    /// Where razor-enhance renders Enhance Speech and Isolate Voice audio (the project cache).
    /// Until this is set, clips with those effects play their original sound.
    pub fn set_ai_audio_cache(&self, dir: impl Into<std::path::PathBuf>) {
        *self.ai.lock() = Some(razor_enhance::Substitute::new(dir));
    }

    /// Forget open AI audio blocks (after new blocks were rendered).
    pub fn reset_ai_audio(&self) {
        if let Some(s) = self.ai.lock().as_mut() {
            s.reset();
        }
    }

    /// Engine blocks so far that had an AI effect but no rendered audio yet.
    pub fn ai_pending_blocks(&self) -> u64 {
        self.ai_pending.load(Ordering::Relaxed)
    }

    fn snapshot(&self) -> Option<(Arc<Project>, u64)> {
        self.project.read().clone()
    }

    pub fn stats(&self) -> AudioStats {
        AudioStats {
            opens: self.counters.opens.load(Ordering::Relaxed),
            seeks: self.counters.seeks.load(Ordering::Relaxed),
            reads: self.counters.reads.load(Ordering::Relaxed),
            failures: self.counters.failures.load(Ordering::Relaxed),
        }
    }

    /// Decoders open right now (all streams).
    pub fn open_decoders(&self) -> usize {
        let list: Vec<_> = self.streams.lock().values().cloned().collect();
        list.iter().map(|s| s.lock().slots.len()).sum()
    }

    /// Open a decoder for each (media, stream) that doesn't have one yet, so the mixer thread
    /// doesn't pay for opening files when playback reaches them.
    pub fn prewarm(&self, keys: &[(MediaId, u32)], rate: u32, channels: u16) {
        let Some((p, rev)) = self.snapshot() else { return };
        for &(media, stream) in keys {
            let Some((path, file_stream)) = audio_file(&p, media, stream) else { continue };
            let entry = self.streams.lock().entry((media, stream)).or_default().clone();
            let have = |s: &Streams| {
                s.slots.iter().any(|x| x.path == path && x.rate == rate && x.channels == channels)
                    || s.failed.as_ref().is_some_and(|(fp, r)| *fp == path && *r == rev)
            };
            if have(&entry.lock()) {
                continue;
            }
            // Open without holding the lock: the mixer may be reading this stream right now.
            let opened = self.open(&path, file_stream, rate, channels);
            let mut s = entry.lock();
            if have(&s) {
                continue;
            }
            match opened {
                Some(slot) => s.slots.push(slot),
                None => s.failed = Some((path, rev)),
            }
        }
    }

    fn open(&self, path: &str, stream: u32, rate: u32, channels: u16) -> Option<Slot> {
        match AudioDecoder::open(Path::new(path), Some(stream), rate, channels) {
            Ok(dec) => {
                self.counters.opens.fetch_add(1, Ordering::Relaxed);
                Some(Slot { dec, path: path.to_string(), stream, rate, channels, next: 0, used: None })
            }
            Err(_) => {
                self.counters.failures.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn read_media(&self, p: &Project, rev: u64, media: MediaId, stream: u32, t: Time, frames: usize, rate: u32, ch: u16, out: &mut [f32]) -> usize {
        let Some((path, file_stream)) = audio_file(p, media, stream) else { return 0 };
        let entry = self.streams.lock().entry((media, stream)).or_default().clone();
        let mut s = entry.lock();
        // Decoders of another file or format are useless now.
        s.slots.retain(|x| x.path == path && x.stream == file_stream && x.rate == rate && x.channels == ch);
        let pos = t.samples(rate);
        let now = Instant::now();
        let idx = match s.slots.iter().position(|x| x.next == pos) {
            Some(i) => i,
            None => {
                let all_busy = s.slots.iter().all(|x| x.used.is_some_and(|u| now.duration_since(u) < BUSY));
                if s.slots.len() < MAX_DECODERS_PER_STREAM && all_busy {
                    if s.failed.as_ref().is_some_and(|(fp, r)| *fp == path && *r == rev) {
                        return 0;
                    }
                    match self.open(&path, file_stream, rate, ch) {
                        Some(slot) => s.slots.push(slot),
                        None => {
                            s.failed = Some((path, rev));
                            return 0;
                        }
                    }
                    s.slots.len() - 1
                } else {
                    // Least recently used one moves.
                    s.slots.iter().enumerate().min_by_key(|(_, x)| x.used).map(|(i, _)| i).expect("a slot exists")
                }
            }
        };
        s.slots[idx].used = Some(now);
        if s.slots[idx].next != pos {
            self.counters.seeks.fetch_add(1, Ordering::Relaxed);
            if s.slots[idx].dec.seek(Time::from_samples(pos, rate)).is_err() {
                s.slots.swap_remove(idx);
                return 0;
            }
            s.slots[idx].next = pos;
        }
        let n = frames.min(out.len() / ch.max(1) as usize);
        let r = s.slots[idx].dec.read(&mut out[..n * ch as usize]);
        match r {
            Ok(got) => {
                self.counters.reads.fetch_add(1, Ordering::Relaxed);
                s.slots[idx].next = pos + got as i64;
                got
            }
            Err(_) => {
                s.slots.swap_remove(idx);
                0
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn read_nested(&self, p: &Arc<Project>, rev: u64, seq: SequenceId, t: Time, frames: usize, rate: u32, ch: u16, out: &mut [f32]) -> usize {
        let blocked = NESTING.with(|n| {
            let n = n.borrow();
            n.len() >= MAX_NEST_DEPTH || n.contains(&seq)
        });
        if blocked || p.sequence(seq).is_none() {
            return 0;
        }
        let entry = self
            .nested
            .lock()
            .entry(seq)
            .or_insert_with(|| Arc::new(Mutex::new(Nested { mixer: Mixer::new(rate, ch as usize), rate, channels: ch, rev: 0 })))
            .clone();
        let mut n = entry.lock();
        if n.rate != rate || n.channels != ch {
            *n = Nested { mixer: Mixer::new(rate, ch as usize), rate, channels: ch, rev: 0 };
        }
        if n.rev != rev {
            if let Some(g) = resolve_audio(p, seq, TimeRange::new(Time::ZERO, Time::MAX)) {
                n.mixer.set_graph(&g);
            }
            n.rev = rev;
        }
        let k = frames.min(out.len() / ch.max(1) as usize);
        NESTING.with(|s| s.borrow_mut().push(seq));
        n.mixer.render(self, t.samples(rate), k, &mut out[..k * ch as usize]);
        NESTING.with(|s| s.borrow_mut().pop());
        k
    }
}

impl AudioProvider for MediaAudio {
    fn read(&self, source: &AudioSource, source_time: Time, frames: usize, rate: u32, channels: u16, out: &mut [f32]) -> usize {
        if frames == 0 || rate == 0 || channels == 0 {
            return 0;
        }
        let Some((p, rev)) = self.snapshot() else { return 0 };
        match source {
            AudioSource::Media { media, stream } => self.read_media(&p, rev, *media, *stream, source_time, frames, rate, channels, out),
            AudioSource::Nested { sequence } => self.read_nested(&p, rev, *sequence, source_time, frames, rate, channels, out),
        }
    }

    /// razor-enhance's contract (`razor_enhance::substitute`): the AI effect works on the
    /// clip's source audio, so the decoded source block is swapped for the cached render here,
    /// before speed and the clip's other effects. Not rendered yet: the original plays.
    fn read_segment(&self, seg: &AudioSegment, source_time: Time, frames: usize, rate: u32, channels: u16, out: &mut [f32]) -> usize {
        let got = self.read(&seg.source, source_time, frames, rate, channels, out);
        let AudioSource::Media { media, stream } = seg.source else { return got };
        // The cache is 48 kHz; at other mixer rates the original plays.
        if got == 0 || rate != 48_000 || razor_enhance::substitute::source_stage(&seg.effects).is_none() {
            return got;
        }
        let Some((p, _)) = self.snapshot() else { return got };
        let mut ai = self.ai.lock();
        let Some(sub) = ai.as_mut() else { return got };
        // Item-local time of this block, for keyframed strength and levels.
        let local = if seg.speed.is_normal() { (source_time - seg.source_in).max(Time::ZERO) } else { Time::ZERO };
        let n = got * channels.max(1) as usize;
        let st = sub.apply(&p, media, stream, &seg.effects, local, source_time.samples(48_000), channels, &mut out[..n]);
        if st == razor_enhance::Status::Pending {
            self.ai_pending.fetch_add(1, Ordering::Relaxed);
        }
        got
    }
}

/// The file to read a media item's audio stream from, and the stream index in that file.
fn audio_file(p: &Project, media: MediaId, stream: u32) -> Option<(String, u32)> {
    let m = p.media(media)?;
    if !m.offline {
        return Some((m.path.clone(), stream));
    }
    let px = m.proxy.as_ref().filter(|x| x.status == razor_core::JobStatus::Done && !x.path.is_empty())?;
    // The proxy keeps the audio streams in order, after its single video stream.
    let ordinal = m.info.audio.iter().position(|a| a.stream_index == stream).unwrap_or(0) as u32;
    let first = if m.info.video.is_some() { 1 } else { 0 };
    Some((px.path.clone(), first + ordinal))
}

/// Decodes and mixes everything as usual but hands the device silence. For tests on a PC with
/// speakers: the clock, the decoders and the mixer all run for real.
pub struct Muted(pub Arc<dyn AudioProvider>);

impl AudioProvider for Muted {
    fn read(&self, source: &AudioSource, t: Time, frames: usize, rate: u32, channels: u16, out: &mut [f32]) -> usize {
        let n = self.0.read(source, t, frames, rate, channels, out);
        let len = (frames * channels as usize).min(out.len());
        out[..len].fill(0.0);
        n
    }
}

/// An `AudioGraph` that plays nothing.
pub fn silent_graph(sample_rate: u32, channels: u16) -> AudioGraph {
    AudioGraph { sample_rate, channels, segments: Vec::new(), tracks: Vec::new(), fades: Vec::new(), master_effects: Vec::new(), master_volume_db: 0.0 }
}

/// One media file's main audio stream from its start, for the source monitor.
pub fn source_graph(p: &Project, media: MediaId) -> AudioGraph {
    let Some(m) = p.media(media) else { return silent_graph(48000, 2) };
    let Some(a) = m.info.audio.first() else { return silent_graph(48000, 2) };
    let track = TrackId(u64::MAX - 1);
    AudioGraph {
        sample_rate: if a.sample_rate > 0 { a.sample_rate } else { 48000 },
        channels: 2,
        segments: vec![AudioSegment {
            track,
            item: ItemId(u64::MAX - 1),
            start: Time::ZERO,
            duration: if m.info.duration >= Time::MAX { Time::ZERO } else { m.info.duration },
            source: AudioSource::Media { media, stream: a.stream_index },
            source_in: Time::ZERO,
            speed: Speed::default(),
            effects: Vec::new(),
        }],
        tracks: vec![AudioTrackMix { track, volume_db: 0.0, pan: 0.0, muted: false, solo: false, effects: Vec::new() }],
        fades: Vec::new(),
        master_effects: Vec::new(),
        master_volume_db: 0.0,
    }
}

/// (media, stream) of every media segment sounding within `range` of `g` (top level only).
fn media_in(g: &AudioGraph, range: TimeRange) -> Vec<(MediaId, u32)> {
    let mut keys = Vec::new();
    for s in &g.segments {
        if let AudioSource::Media { media, stream } = s.source {
            if TimeRange::at(s.start, s.duration).overlaps(range) && !keys.contains(&(media, stream)) {
                keys.push((media, stream));
            }
        }
    }
    keys
}

#[derive(Clone, Copy)]
struct PlayState {
    playing: bool,
    from: Time,
    speed: f64,
    started: Instant,
}

struct Prewarm {
    keys: Vec<(MediaId, u32)>,
    rate: u32,
    channels: u16,
}

/// The engine's `AudioOut`: one cpal output with its mixer, playing a sequence or a source.
pub struct ProgramAudio {
    out: AudioOutput,
    provider: Arc<MediaAudio>,
    graph: Mutex<Option<AudioGraph>>,
    st: Mutex<PlayState>,
    prewarm: Sender<Prewarm>,
    muted: bool,
}

impl ProgramAudio {
    /// Open the output. `muted` plays silence while decoding and mixing for real (tests).
    pub fn start(config: OutputConfig, muted: bool) -> ProgramAudio {
        let provider = MediaAudio::new();
        let feed: Arc<dyn AudioProvider> = if muted { Arc::new(Muted(provider.clone())) } else { provider.clone() };
        let out = AudioOutput::start(feed, config);
        let (tx, rx) = unbounded::<Prewarm>();
        {
            let provider = Arc::downgrade(&provider);
            std::thread::Builder::new()
                .name("razor-audio-prewarm".into())
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        let Some(p) = provider.upgrade() else { return };
                        p.prewarm(&job.keys, job.rate, job.channels);
                    }
                })
                .expect("spawn prewarm thread");
        }
        ProgramAudio {
            out,
            provider,
            graph: Mutex::new(None),
            st: Mutex::new(PlayState { playing: false, from: Time::ZERO, speed: 1.0, started: Instant::now() }),
            prewarm: tx,
            muted,
        }
    }

    pub fn output(&self) -> &AudioOutput {
        &self.out
    }
    pub fn provider(&self) -> &Arc<MediaAudio> {
        &self.provider
    }
    pub fn muted(&self) -> bool {
        self.muted
    }

    fn load(&self, g: AudioGraph) {
        let mut cur = self.graph.lock();
        if cur.as_ref() != Some(&g) {
            self.out.set_graph(g.clone());
            *cur = Some(g);
        }
    }
}

impl AudioOut for ProgramAudio {
    fn set_program(&self, program: AudioProgram) {
        let g = match program {
            AudioProgram::Silence => silent_graph(48000, 2),
            AudioProgram::Sequence { project, sequence } => {
                let g = resolve_audio(&project, sequence, TimeRange::new(Time::ZERO, Time::MAX)).unwrap_or_else(|| silent_graph(48000, 2));
                self.provider.set_project(project);
                g
            }
            AudioProgram::Source { project, media } => {
                let g = source_graph(&project, media);
                self.provider.set_project(project);
                g
            }
        };
        self.load(g);
    }

    fn play(&self, from: Time, speed: f64) -> bool {
        let mut st = self.st.lock();
        if speed == 0.0 || !speed.is_finite() || speed.abs() > MAX_SHUTTLE_AUDIO {
            if st.playing {
                self.out.pause();
            }
            st.playing = false;
            return false;
        }
        if let Some(g) = self.graph.lock().as_ref() {
            let ahead = PREWARM_AHEAD.scale(speed.abs().max(1.0));
            let range = if speed > 0.0 { TimeRange::new(from, from + ahead) } else { TimeRange::new(from - ahead, from + Time(1)) };
            let keys = media_in(g, range);
            if !keys.is_empty() {
                // The mixer runs at the device's rate (48 kHz until a device opens).
                let rate = match self.out.status().sample_rate {
                    0 => 48000,
                    r => r,
                };
                let _ = self.prewarm.send(Prewarm { keys, rate, channels: g.channels.clamp(1, 2) });
            }
        }
        self.out.play(from, speed);
        *st = PlayState { playing: true, from, speed, started: Instant::now() };
        true
    }

    fn stop(&self) {
        let mut st = self.st.lock();
        if st.playing {
            self.out.pause();
        }
        st.playing = false;
    }

    fn position(&self) -> Option<Time> {
        let st = *self.st.lock();
        if !st.playing {
            return None;
        }
        let c = self.out.clock();
        if !c.playing {
            return None;
        }
        // Until sound comes out, the output reports the commanded start.
        if c.time == st.from {
            return None;
        }
        // Right after `play`, the clock can still hold a reading from before it (the device
        // callback hasn't run since). Sound can't be further from the start than the time
        // since `play` allows, so anything else is that stale reading. After a few device
        // periods every reading is current.
        let since = st.started.elapsed();
        if since < Duration::from_millis(60) {
            let reach = Time::from_secs((since.as_secs_f64() + 0.005) * st.speed.abs());
            let ok = if st.speed > 0.0 { c.time > st.from && c.time <= st.from + reach } else { c.time < st.from && c.time >= st.from - reach };
            if !ok {
                return None;
            }
        }
        Some(c.time)
    }

    fn scrub(&self, at: Time) {
        if !self.st.lock().playing {
            self.out.scrub(at);
        }
    }
}

/// One engine's handle on a shared `ProgramAudio` (see the module docs).
pub struct AudioPort {
    out: Arc<ProgramAudio>,
    id: u64,
    owner: Arc<AtomicU64>,
    program: Mutex<Option<AudioProgram>>,
    /// This port loaded its program into the output since it last took over.
    loaded: AtomicBool,
}

impl AudioPort {
    /// Ports on one output, one per engine. The first owns the output until another plays.
    pub fn split(out: Arc<ProgramAudio>, n: usize) -> Vec<Arc<AudioPort>> {
        let owner = Arc::new(AtomicU64::new(1));
        (1..=n as u64)
            .map(|id| Arc::new(AudioPort { out: out.clone(), id, owner: owner.clone(), program: Mutex::new(None), loaded: AtomicBool::new(false) }))
            .collect()
    }

    pub fn output(&self) -> &Arc<ProgramAudio> {
        &self.out
    }

    /// True while this port's engine has the device.
    pub fn owns(&self) -> bool {
        self.owner.load(Ordering::Acquire) == self.id
    }

    /// Take the output over: load this engine's program if another engine had it.
    fn take(&self) {
        let prev = self.owner.swap(self.id, Ordering::AcqRel);
        if prev != self.id || !self.loaded.load(Ordering::Acquire) {
            if let Some(p) = self.program.lock().clone() {
                self.out.set_program(p);
                self.loaded.store(true, Ordering::Release);
            }
        }
    }
}

impl AudioOut for AudioPort {
    fn set_program(&self, program: AudioProgram) {
        *self.program.lock() = Some(program.clone());
        if self.owns() {
            self.out.set_program(program);
            self.loaded.store(true, Ordering::Release);
        } else {
            self.loaded.store(false, Ordering::Release);
        }
    }

    fn play(&self, from: Time, speed: f64) -> bool {
        self.take();
        self.out.play(from, speed)
    }

    fn stop(&self) {
        if self.owns() {
            self.out.stop();
        }
    }

    fn position(&self) -> Option<Time> {
        if self.owns() { self.out.position() } else { None }
    }

    fn scrub(&self, at: Time) {
        self.take();
        self.out.scrub(at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muted_provider_reads_but_outputs_zeros() {
        struct Ones;
        impl AudioProvider for Ones {
            fn read(&self, _: &AudioSource, _: Time, frames: usize, _: u32, ch: u16, out: &mut [f32]) -> usize {
                out[..frames * ch as usize].fill(1.0);
                frames
            }
        }
        let m = Muted(Arc::new(Ones));
        let mut buf = vec![0.5f32; 512];
        let n = m.read(&AudioSource::Media { media: MediaId(1), stream: 1 }, Time::ZERO, 256, 48000, 2, &mut buf);
        assert_eq!(n, 256);
        assert!(buf.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn source_graph_plays_the_first_audio_stream() {
        let mut p = Project::new("t");
        let m = razor_engine::mock::add_test_media(&mut p, "Clip", 4.0, razor_core::Rate::FPS_30);
        let g = source_graph(&p, m);
        assert_eq!(g.segments.len(), 1);
        assert_eq!(g.segments[0].source, AudioSource::Media { media: m, stream: 1 });
        assert_eq!(g.segments[0].duration, Time::from_secs(4.0));
        assert_eq!(media_in(&g, TimeRange::new(Time::from_secs(3.0), Time::from_secs(9.0))), vec![(m, 1)]);
        assert!(media_in(&g, TimeRange::new(Time::from_secs(5.0), Time::from_secs(9.0))).is_empty());
    }

    #[test]
    fn ports_hand_the_output_over() {
        let mut p = Project::new("t");
        let m = razor_engine::mock::add_test_media(&mut p, "Clip", 4.0, razor_core::Rate::FPS_30);
        let p = Arc::new(p);
        let out = Arc::new(ProgramAudio::start(OutputConfig { device: Some("no such device for this test".into()), ..Default::default() }, true));
        let ports = AudioPort::split(out.clone(), 2);
        let seq = p.active_sequence.unwrap();
        ports[0].set_program(AudioProgram::Sequence { project: p.clone(), sequence: seq });
        ports[1].set_program(AudioProgram::Source { project: p.clone(), media: m });
        // The program port owns the output first, so its (empty) sequence mix is loaded.
        assert!(ports[0].owns() && !ports[1].owns());
        assert!(out.graph.lock().as_ref().is_some_and(|g| g.segments.is_empty()));
        // The source plays: it takes the device and its clip's audio is what plays.
        assert!(ports[1].play(Time::ZERO, 1.0));
        assert!(ports[1].owns() && !ports[0].owns());
        assert_eq!(out.graph.lock().as_ref().map(|g| g.segments.len()), Some(1));
        // The program's stop and position don't touch the source's playback.
        ports[0].stop();
        assert!(out.st.lock().playing);
        assert_eq!(ports[0].position(), None);
        // A new revision for the program while the source plays waits until it plays again.
        ports[0].set_program(AudioProgram::Sequence { project: p.clone(), sequence: seq });
        assert_eq!(out.graph.lock().as_ref().map(|g| g.segments.len()), Some(1));
        ports[1].stop();
        assert!(!out.st.lock().playing);
        ports[0].play(Time::ZERO, 1.0);
        assert!(out.graph.lock().as_ref().is_some_and(|g| g.segments.is_empty()));
        ports[0].stop();
    }

    #[test]
    fn offline_media_reads_its_proxy_audio() {
        let mut p = Project::new("t");
        let m = razor_engine::mock::add_test_media(&mut p, "Clip", 4.0, razor_core::Rate::FPS_30);
        assert_eq!(audio_file(&p, m, 1).unwrap().1, 1);
        p.media_mut(m).unwrap().offline = true;
        assert!(audio_file(&p, m, 1).is_none());
        p.media_mut(m).unwrap().proxy = Some(razor_core::Proxy { path: "px.mp4".into(), width: 540, height: 960, status: razor_core::JobStatus::Done });
        assert_eq!(audio_file(&p, m, 1), Some(("px.mp4".to_string(), 1)));
    }
}
