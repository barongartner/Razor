//! Live playback: a cpal output stream at the device's own rate, a mixer thread that renders
//! the timeline ahead into a lock-free ring, a transport (play, pause, seek, J/K/L shuttle,
//! scrub), and the playback clock the engine syncs video to.
//!
//! Threads:
//! - device callback (cpal): copies blocks from the ring to the device and publishes the clock.
//!   No locks, no allocation, no syscalls beyond reading the time.
//! - mixer thread: owns the `Mixer` and the provider, renders blocks while the ring is below
//!   its target fill, and runs the meters.
//! - device thread: owns the cpal stream; rebuilds it when the device disappears, errors, or
//!   (when following the system default) the default output changes.
//!
//! The clock is the timeline instant leaving the speakers now: the callback knows which block
//! frame it is writing, cpal's timestamps give the output latency, and readers extrapolate
//! between callbacks with the monotonic clock.
//!
//! Free-running: when the device callback hasn't run for `DEVICE_STALL` while the transport
//! plays (no output device, a broken stream, an ALSA-to-PulseAudio bridge that never starts),
//! the mixer thread keeps time itself on the monotonic clock: it renders at real-time pace,
//! marks the block that would be audible for the meters and publishes the clock, so meters,
//! loudness and the playhead still move. Nothing goes into the ring while it free-runs.
//!
//! Underruns never stop the clock. When the ring runs dry while playing, the speakers get
//! silence but the clock keeps running at the play speed (the picture keeps moving); the mixer
//! jumps ahead to where the speakers are, and the callback skips whatever audio arrives for an
//! instant already gone, so sound comes back in sync instead of everything stalling until the
//! mixer catches up. Both audio threads ask Windows for audio priority (see [`crate::prio`]).

use crate::meters::{MeterBank, MeterSnapshot, MeterState};
use crate::mixer::Mixer;
use crate::ring::{BLOCK_CHANNELS, BLOCK_FRAMES, BlockHeader, BlockRing};
use crate::AudioProvider;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use parking_lot::Mutex;
use razor_core::{AudioGraph, FLICKS_PER_SECOND, Time};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Shuttle speeds above this play silence (the timeline still moves).
pub const MAX_SHUTTLE_AUDIO: f64 = 8.0;
/// How long a scrub snippet plays.
pub const SCRUB_SNIPPET: Duration = Duration::from_millis(70);
/// The device counts as stalled when its callback hasn't run for this long while playing.
pub const DEVICE_STALL: Duration = Duration::from_millis(300);

#[derive(Clone, Debug)]
pub struct OutputConfig {
    /// Output device: None follows the system default (and moves when it changes); Some picks
    /// the first device whose name contains this text (case-insensitive).
    pub device: Option<String>,
    /// How far ahead the mixer renders. Lower is snappier for live edits, higher survives
    /// heavier CPU load. 150 ms rides out software HEVC decoding on every core of the i7-4790
    /// (80 ms underran there).
    pub render_ahead: Duration,
    /// Rate to run the stream (and the mixer) at. Windows converts to the device's own rate,
    /// so a 192 kHz Realtek doesn't make the mixer do four times the work. None uses the
    /// device's default rate.
    pub sample_rate: Option<u32>,
}

impl Default for OutputConfig {
    fn default() -> Self {
        OutputConfig { device: None, render_ahead: Duration::from_millis(150), sample_rate: Some(48000) }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OutputStatus {
    /// Device name, empty when there's no device.
    pub device: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// Output latency the device reports (time from the callback to the speakers).
    pub device_latency: Duration,
    pub underruns: u64,
    /// Times the mixer jumped ahead to where the speakers already were (after an underrun).
    pub skips: u64,
    pub stream_errors: u64,
    pub last_error: Option<String>,
}

/// What the speakers are playing.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ClockReading {
    /// Timeline time audible now (or the paused position).
    pub time: Time,
    /// The transport is running (sound may still be a few ms from the speakers).
    pub playing: bool,
    /// Timeline seconds per real second (1.0 normal, -2.0 for J twice, 0.0 paused).
    pub rate: f64,
}

/// Seqlock-protected clock published by the callback.
struct ClockCell {
    seq: AtomicU64,
    time: AtomicI64,
    step_bits: AtomicU64,
    at_ns: AtomicU64,
    valid: AtomicBool,
}

impl ClockCell {
    fn new() -> ClockCell {
        ClockCell { seq: AtomicU64::new(0), time: AtomicI64::new(0), step_bits: AtomicU64::new(0), at_ns: AtomicU64::new(0), valid: AtomicBool::new(false) }
    }
    /// Writer: only the callback.
    fn publish(&self, time: i64, flicks_per_sec: f64, at_ns: u64, valid: bool) {
        let s = self.seq.load(Ordering::Relaxed);
        self.seq.store(s + 1, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.time.store(time, Ordering::Relaxed);
        self.step_bits.store(flicks_per_sec.to_bits(), Ordering::Relaxed);
        self.at_ns.store(at_ns, Ordering::Relaxed);
        self.valid.store(valid, Ordering::Relaxed);
        self.seq.store(s + 2, Ordering::Release);
    }
    fn read(&self) -> (i64, f64, u64, bool) {
        loop {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let v = (
                self.time.load(Ordering::Relaxed),
                f64::from_bits(self.step_bits.load(Ordering::Relaxed)),
                self.at_ns.load(Ordering::Relaxed),
                self.valid.load(Ordering::Relaxed),
            );
            std::sync::atomic::fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == s1 {
                return v;
            }
        }
    }
}

struct Shared {
    ring: BlockRing,
    meters: MeterBank,
    clock: ClockCell,
    origin: Instant,
    epoch: AtomicU64,
    /// Transport as last commanded (what the UI shows when nothing is audible yet).
    playing: AtomicBool,
    position: AtomicI64,
    rate_bits: AtomicU64,
    device_rate: AtomicU32,
    device_channels: AtomicU32,
    latency_ns: AtomicU64,
    underruns: AtomicU64,
    skips: AtomicU64,
    /// Timeline time of the next frame the callback writes, for `head_epoch` (0: none yet).
    /// The mixer jumps here when it fell behind the speakers.
    head_time: AtomicI64,
    head_epoch: AtomicU64,
    stream_errors: AtomicU64,
    stream_broken: AtomicBool,
    quit: AtomicBool,
    status: Mutex<OutputStatus>,
    /// `now_ns` + 1 at the device callback's last run (0: never).
    last_callback_ns: AtomicU64,
    /// The mixer thread is keeping time itself (see the module docs).
    free_running: AtomicBool,
}

impl Shared {
    fn now_ns(&self) -> u64 {
        self.origin.elapsed().as_nanos() as u64
    }
    fn rate(&self) -> f64 {
        f64::from_bits(self.rate_bits.load(Ordering::Relaxed))
    }
}

enum Cmd {
    Graph(Box<AudioGraph>),
    /// Start (or restart) rendering at `at` with `rate`, stamped with `epoch`.
    Play { at: Time, rate: f64, epoch: u64, until: Option<Time> },
    Stop,
    ResetLoudness,
    Device { rate: u32 },
}

/// The live audio output. Create one per app; it lives for the session.
pub struct AudioOutput {
    shared: Arc<Shared>,
    tx: Sender<Cmd>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl AudioOutput {
    /// Open the output and start the mixer and device threads. Never fails: with no device
    /// the transport still runs (silently) and the device thread keeps looking for one.
    pub fn start(provider: Arc<dyn AudioProvider>, config: OutputConfig) -> AudioOutput {
        let shared = Arc::new(Shared {
            ring: BlockRing::new(MeterBank::history() / 2),
            meters: MeterBank::new(),
            clock: ClockCell::new(),
            origin: Instant::now(),
            epoch: AtomicU64::new(1),
            playing: AtomicBool::new(false),
            position: AtomicI64::new(0),
            rate_bits: AtomicU64::new(1.0f64.to_bits()),
            device_rate: AtomicU32::new(48000),
            device_channels: AtomicU32::new(2),
            latency_ns: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            skips: AtomicU64::new(0),
            head_time: AtomicI64::new(0),
            head_epoch: AtomicU64::new(0),
            stream_errors: AtomicU64::new(0),
            stream_broken: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            status: Mutex::new(OutputStatus::default()),
            last_callback_ns: AtomicU64::new(0),
            free_running: AtomicBool::new(false),
        });
        let (tx, rx) = unbounded();
        let mut threads = Vec::new();
        {
            let shared = shared.clone();
            let ahead = config.render_ahead;
            threads.push(
                std::thread::Builder::new()
                    .name("razor-audio-mixer".into())
                    .spawn(move || mixer_thread(shared, provider, rx, ahead))
                    .expect("spawn mixer thread"),
            );
        }
        {
            let shared = shared.clone();
            let tx = tx.clone();
            let (ready_tx, ready_rx) = bounded(1);
            threads.push(
                std::thread::Builder::new()
                    .name("razor-audio-device".into())
                    .spawn(move || device_thread(shared, tx, config.device, config.sample_rate, ready_tx))
                    .expect("spawn device thread"),
            );
            // Give the device a moment to open so the status is meaningful right away.
            let _ = ready_rx.recv_timeout(Duration::from_secs(2));
        }
        AudioOutput { shared, tx, threads }
    }

    /// Load the graph to play (call again after every edit; DSP state carries over).
    pub fn set_graph(&self, graph: AudioGraph) {
        let _ = self.tx.send(Cmd::Graph(Box::new(graph)));
    }

    /// Play from `at` at `rate` (1.0 normal; L/J shuttle: 2, 4, 8, -1, -2 ...).
    pub fn play(&self, at: Time, rate: f64) {
        let epoch = self.shared.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.shared.position.store(at.0, Ordering::Relaxed);
        self.shared.rate_bits.store(rate.to_bits(), Ordering::Relaxed);
        self.shared.playing.store(true, Ordering::Release);
        let _ = self.tx.send(Cmd::Play { at, rate, epoch, until: None });
    }

    /// Stop where the audio is now. Returns the paused position.
    pub fn pause(&self) -> Time {
        let at = self.clock().time;
        self.shared.epoch.fetch_add(1, Ordering::AcqRel);
        self.shared.playing.store(false, Ordering::Release);
        self.shared.position.store(at.0, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::Stop);
        at
    }

    /// Jump to `at`; keeps playing if it was.
    pub fn seek(&self, at: Time) {
        if self.shared.playing.load(Ordering::Acquire) {
            self.play(at, self.shared.rate());
        } else {
            self.shared.position.store(at.0, Ordering::Relaxed);
        }
    }

    /// Change shuttle speed without moving.
    pub fn set_rate(&self, rate: f64) {
        let at = self.clock().time;
        if rate == 0.0 {
            self.pause();
        } else {
            self.play(at, rate);
        }
    }

    /// Play a short snippet at `at` (dragging the playhead). Leaves the transport paused at `at`.
    pub fn scrub(&self, at: Time) {
        let epoch = self.shared.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.shared.playing.store(false, Ordering::Release);
        self.shared.position.store(at.0, Ordering::Relaxed);
        let until = at + Time::from_secs(SCRUB_SNIPPET.as_secs_f64());
        let _ = self.tx.send(Cmd::Play { at, rate: 1.0, epoch, until: Some(until) });
    }

    /// Start a new integrated loudness measurement.
    pub fn reset_loudness(&self) {
        let _ = self.tx.send(Cmd::ResetLoudness);
    }

    /// The timeline instant leaving the speakers now. Video follows this.
    pub fn clock(&self) -> ClockReading {
        read_clock(&self.shared)
    }

    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Acquire)
    }

    pub fn meters(&self) -> MeterSnapshot {
        self.shared.meters.snapshot()
    }

    /// True while the device isn't taking audio and the mixer keeps time on its own.
    pub fn free_running(&self) -> bool {
        self.shared.free_running.load(Ordering::Relaxed)
    }

    pub fn status(&self) -> OutputStatus {
        let mut s = self.shared.status.lock().clone();
        s.underruns = self.shared.underruns.load(Ordering::Relaxed);
        s.skips = self.shared.skips.load(Ordering::Relaxed);
        s.stream_errors = self.shared.stream_errors.load(Ordering::Relaxed);
        s.device_latency = Duration::from_nanos(self.shared.latency_ns.load(Ordering::Relaxed));
        s
    }

    /// Names of the output devices (for a settings menu).
    pub fn devices() -> Vec<String> {
        let host = cpal::default_host();
        host.output_devices().map(|d| d.map(|d| device_name(&d)).collect()).unwrap_or_default()
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        let _ = self.tx.send(Cmd::Stop);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn read_clock(sh: &Shared) -> ClockReading {
    let playing = sh.playing.load(Ordering::Acquire);
    let rate = if playing { sh.rate() } else { 0.0 };
    let pos = Time(sh.position.load(Ordering::Relaxed));
    if !playing {
        return ClockReading { time: pos, playing: false, rate: 0.0 };
    }
    let (t, fps, at_ns, valid) = sh.clock.read();
    if !valid {
        // Started but nothing has reached the speakers yet.
        return ClockReading { time: pos, playing: true, rate };
    }
    // Extrapolate since the last callback, at most 100 ms (a stalled device shouldn't run
    // the picture away).
    let dt = (sh.now_ns().saturating_sub(at_ns) as f64 * 1e-9).min(0.1);
    ClockReading { time: Time(t + (fps * dt) as i64), playing: true, rate }
}

fn device_name(d: &cpal::Device) -> String {
    d.description().map(|x| x.name().to_string()).unwrap_or_else(|_| d.to_string())
}

// ---------------------------------------------------------------------------------------------
// Mixer thread.

struct Transport {
    active: bool,
    /// Timeline position in samples (fractional for shuttle).
    pos: f64,
    rate: f64,
    epoch: u64,
    until: Option<f64>,
}

fn mixer_thread(sh: Arc<Shared>, provider: Arc<dyn AudioProvider>, rx: Receiver<Cmd>, ahead: Duration) {
    crate::prio::boost_audio_thread(false);
    let mut rate = sh.device_rate.load(Ordering::Relaxed);
    let mut graph: Option<Box<AudioGraph>> = None;
    let mut channels = 2usize;
    let mut mixer = Mixer::new(rate, channels);
    let mut meters = MeterState::new(rate, channels);
    let mut tr = Transport { active: false, pos: 0.0, rate: 1.0, epoch: 0, until: None };
    let mut seq: u64 = 1;
    // Scratch for shuttle rendering: up to MAX_SHUTTLE_AUDIO blocks of timeline per block.
    let shuttle_cap = (BLOCK_FRAMES as f64 * MAX_SHUTTLE_AUDIO) as usize + 4;
    let mut shuttle = vec![0.0f32; shuttle_cap * BLOCK_CHANNELS];
    let mut block = vec![0.0f32; BLOCK_FRAMES * BLOCK_CHANNELS];
    // When the transport last started, and the free-run state (see the module docs).
    let mut play_started = Instant::now();
    let mut play_from = 0.0f64;
    let mut free: Option<FreeRun> = None;
    loop {
        if sh.quit.load(Ordering::Acquire) {
            return;
        }
        let target_blocks = ((ahead.as_secs_f64() * rate as f64) / BLOCK_FRAMES as f64).ceil().max(2.0) as usize;
        let target_blocks = target_blocks.min(sh.ring.capacity() / 2);
        let stalled = tr.active && play_started.elapsed() > DEVICE_STALL && {
            let last = sh.last_callback_ns.load(Ordering::Relaxed);
            last == 0 || sh.now_ns().saturating_sub(last - 1) > DEVICE_STALL.as_nanos() as u64
        };
        match (&mut free, stalled) {
            (None, true) => {
                // Pick up where the wall clock says playback is (the blocks queued for the
                // device were never heard).
                if tr.until.is_none() {
                    tr.pos = (play_from + play_started.elapsed().as_secs_f64() * rate as f64 * tr.rate).max(0.0);
                    mixer.reset();
                }
                free = Some(FreeRun::new(Instant::now(), seq));
                sh.free_running.store(true, Ordering::Relaxed);
            }
            (Some(_), false) => {
                free = None;
                sh.free_running.store(false, Ordering::Relaxed);
            }
            _ => {}
        }
        if let Some(f) = &mut free {
            f.publish(&sh, rate);
        }
        let want_render = match &free {
            Some(f) => tr.active && f.wants_block(rate, ahead),
            None => tr.active && sh.ring.len() < target_blocks,
        };
        // Idle: sleep until a command arrives (near-zero CPU when paused). Playing with a full
        // ring: wake about twice per block to top it up.
        let wait = if tr.active { Duration::from_millis(2) } else { Duration::from_millis(250) };
        if !want_render {
            // Ahead of the speakers: the moment for work that must stay off the render path.
            mixer.maintain();
        }
        let cmd = if want_render { rx.try_recv().ok() } else { rx.recv_timeout(wait).ok() };
        if let Some(cmd) = cmd {
            match cmd {
                Cmd::Graph(g) => {
                    let ch = (g.channels as usize).clamp(1, 2);
                    if ch != channels {
                        channels = ch;
                        mixer = Mixer::new(rate, channels);
                        meters = MeterState::new(rate, channels);
                    }
                    mixer.set_graph(&g);
                    graph = Some(g);
                }
                Cmd::Play { at, rate: r, epoch, until } => {
                    tr = Transport {
                        active: true,
                        pos: at.0 as f64 * rate as f64 / FLICKS_PER_SECOND as f64,
                        rate: r,
                        epoch,
                        until: until.map(|u| u.0 as f64 * rate as f64 / FLICKS_PER_SECOND as f64),
                    };
                    mixer.reset();
                    play_started = Instant::now();
                    play_from = tr.pos;
                    if free.take().is_some() {
                        sh.free_running.store(false, Ordering::Relaxed);
                    }
                }
                Cmd::Stop => {
                    tr.active = false;
                    if free.take().is_some() {
                        sh.free_running.store(false, Ordering::Relaxed);
                        sh.meters.audible.store(u64::MAX, Ordering::Release);
                    }
                }
                Cmd::ResetLoudness => meters.reset_loudness(),
                Cmd::Device { rate: r } => {
                    if r != rate {
                        // Carry on from the same timeline place at the new rate.
                        let secs = tr.pos / rate as f64;
                        rate = r;
                        tr.pos = secs * rate as f64;
                        if let Some(u) = tr.until.as_mut() {
                            *u = *u / mixer.rate() as f64 * rate as f64;
                        }
                        mixer = Mixer::new(rate, channels);
                        meters = MeterState::new(rate, channels);
                        if let Some(g) = &graph {
                            mixer.set_graph(g);
                        }
                    }
                }
            }
            continue;
        }
        if !want_render {
            continue;
        }
        catch_up(&sh, &mut tr, rate);
        let header = transport_block(&mut tr, &mut mixer, &*provider, rate, channels, &mut shuttle, &mut block, seq);
        let n = header.frames as usize;
        meters.on_block(&mut mixer, &block[..n * channels]);
        meters.publish(&sh.meters, seq);
        if let Some(f) = &mut free {
            // Free-running: the block is "played" on the wall clock, not queued.
            f.rendered(seq, &header);
            seq += 1;
            continue;
        }
        // Safe: this thread is the only producer.
        if let Some(slot) = unsafe { sh.ring.write_slot() } {
            slot.header = header;
            slot.samples[..n * channels].copy_from_slice(&block[..n * channels]);
            unsafe { sh.ring.push() };
        }
        seq += 1;
    }
}

/// The mixer keeping time while the device is stalled: block k of the run is "audible" from
/// `start + k * BLOCK_FRAMES / rate` on the monotonic clock.
struct FreeRun {
    start: Instant,
    first_seq: u64,
    /// Blocks rendered since `start`, with (seq, time, step) of the recent ones.
    count: u64,
    recent: std::collections::VecDeque<(u64, i64, f64)>,
}

impl FreeRun {
    fn new(start: Instant, first_seq: u64) -> FreeRun {
        FreeRun { start, first_seq, count: 0, recent: std::collections::VecDeque::with_capacity(64) }
    }
    /// Device frames that would have played since `start`.
    fn elapsed_frames(&self, rate: u32) -> f64 {
        self.start.elapsed().as_secs_f64() * rate as f64
    }
    /// Render another block: keep `ahead` of the wall clock, like the ring would.
    fn wants_block(&self, rate: u32, ahead: Duration) -> bool {
        (self.count as f64) * (BLOCK_FRAMES as f64) < self.elapsed_frames(rate) + ahead.as_secs_f64() * rate as f64
    }
    fn rendered(&mut self, seq: u64, h: &BlockHeader) {
        if self.count == 0 {
            self.first_seq = seq;
        }
        self.count += 1;
        if self.recent.len() == 64 {
            self.recent.pop_front();
        }
        self.recent.push_back((seq, h.time, h.step));
    }
    /// Mark the block playing now for the meters, and publish the clock.
    fn publish(&self, sh: &Shared, rate: u32) {
        let pos = self.elapsed_frames(rate);
        let k = (pos / BLOCK_FRAMES as f64).floor() as u64;
        let seq = self.first_seq + k;
        let Some(&(s, time, step)) = self.recent.iter().rev().find(|r| r.0 <= seq) else { return };
        let into = pos - ((s - self.first_seq) * BLOCK_FRAMES as u64) as f64;
        let t = time + (into.min(BLOCK_FRAMES as f64) * step) as i64;
        sh.clock.publish(t, step * rate as f64, sh.now_ns(), true);
        sh.meters.audible.store(s, Ordering::Release);
    }
}

/// After an underrun the speakers (and the clock) moved on without this run's audio: when the
/// ring is empty and the callback's write position for this run is ahead of the transport,
/// jump there plus two blocks, instead of rendering audio for instants already gone.
fn catch_up(sh: &Shared, tr: &mut Transport, rate: u32) -> bool {
    if !tr.active || tr.until.is_some() || tr.rate == 0.0 || !sh.ring.is_empty() || !sh.playing.load(Ordering::Acquire) {
        return false;
    }
    if sh.head_epoch.load(Ordering::Acquire) != tr.epoch {
        return false;
    }
    let head = sh.head_time.load(Ordering::Relaxed) as f64 * rate as f64 / FLICKS_PER_SECOND as f64;
    let dir = tr.rate.signum();
    // Only when the speakers really got ahead (silence went out): an empty ring with the
    // transport exactly at the write position is just a ring that was drained on time.
    if (head - tr.pos) * dir <= 1.0 {
        return false;
    }
    let target = head + dir * (2 * BLOCK_FRAMES) as f64 * tr.rate.abs();
    tr.pos = if dir < 0.0 { target.max(0.0) } else { target };
    sh.skips.fetch_add(1, Ordering::Relaxed);
    true
}

/// Render the transport's next block into `block` (interleaved, `channels`), move the
/// transport past it, and return the block's header (stamped with where the block starts).
#[allow(clippy::too_many_arguments)]
fn transport_block(
    tr: &mut Transport,
    mixer: &mut Mixer,
    provider: &dyn AudioProvider,
    rate: u32,
    channels: usize,
    shuttle: &mut [f32],
    block: &mut [f32],
    seq: u64,
) -> BlockHeader {
    let n = BLOCK_FRAMES;
    let shuttle_cap = shuttle.len() / BLOCK_CHANNELS;
    let step_samples = tr.rate;
    let silent = tr.rate.abs() > MAX_SHUTTLE_AUDIO || tr.rate == 0.0;
    if silent {
        block[..n * channels].fill(0.0);
    } else if tr.rate == 1.0 {
        let t0 = tr.pos.round() as i64;
        mixer.render(provider, t0, n, &mut block[..n * channels]);
    } else {
        // Shuttle: render the timeline span at normal speed and resample it to one block
        // (pitch moves with speed, like tape). Reverse reads the span backwards.
        let m = ((n as f64 * tr.rate.abs()).round() as usize).clamp(2, shuttle_cap - 2);
        let start = if tr.rate > 0.0 { tr.pos.floor() as i64 } else { tr.pos.floor() as i64 - m as i64 };
        mixer.render(provider, start, m + 1, &mut shuttle[..(m + 1) * channels]);
        for i in 0..n {
            let x = i as f64 * (m as f64 / n as f64);
            let x = if tr.rate > 0.0 { x } else { m as f64 - x };
            let j = (x.floor() as usize).min(m - 1);
            let fr = (x - j as f64) as f32;
            for c in 0..channels {
                let a = shuttle[j * channels + c];
                let b = shuttle[(j + 1) * channels + c];
                block[i * channels + c] = a + (b - a) * fr;
            }
        }
    }
    let header = BlockHeader {
        epoch: tr.epoch,
        seq,
        time: (tr.pos * FLICKS_PER_SECOND as f64 / rate as f64).round() as i64,
        step: step_samples * FLICKS_PER_SECOND as f64 / rate as f64,
        frames: n as u32,
        channels: channels as u32,
        rate,
    };
    tr.pos += n as f64 * tr.rate;
    if tr.pos < 0.0 && tr.rate < 0.0 {
        // Reverse shuttle hit the start: stop there.
        tr.pos = 0.0;
        tr.active = false;
    }
    if let Some(u) = tr.until {
        if tr.pos >= u {
            tr.active = false;
        }
    }
    header
}

// ---------------------------------------------------------------------------------------------
// Device callback.

#[derive(Copy, Clone, Default)]
struct Anchor {
    /// Device frame index where the block's first frame was written.
    frame: u64,
    epoch: u64,
    time: i64,
    step: f64,
    frames: u32,
    seq: u64,
}

const ANCHORS: usize = 128;

/// Recent block starts, newest last (fixed ring, no allocation).
struct Anchors {
    list: [Anchor; ANCHORS],
    head: usize,
    len: usize,
}

impl Anchors {
    fn push(&mut self, a: Anchor) {
        let i = (self.head + self.len) % ANCHORS;
        self.list[i] = a;
        if self.len < ANCHORS {
            self.len += 1;
        } else {
            self.head = (self.head + 1) % ANCHORS;
        }
    }
    /// Newest anchor that starts at or before `frame`.
    fn find(&self, frame: i64) -> Option<Anchor> {
        (0..self.len).rev().map(|k| self.list[(self.head + k) % ANCHORS]).find(|a| a.frame as i64 <= frame)
    }
    fn newest(&self) -> Option<Anchor> {
        (self.len > 0).then(|| self.list[(self.head + self.len - 1) % ANCHORS])
    }
}

impl Anchor {
    /// Timeline time at device frame `frame`, running on past the block's end at the same step
    /// (an underrun: silence went out, but the timeline kept moving).
    fn time_at(&self, frame: i64) -> i64 {
        self.time + ((frame - self.frame as i64) as f64 * self.step) as i64
    }
}

/// Everything the callback owns. Preallocated; `fill` never allocates.
pub(crate) struct Callback {
    sh: Arc<Shared>,
    rate: u32,
    dev_ch: usize,
    written: u64,
    anchors: Anchors,
    /// Epoch whose audio has started coming out (underruns only count after that).
    started: u64,
    starving: bool,
    /// Silence went out mid-run: the next block may be for an instant already gone.
    realign: bool,
}

impl Callback {
    fn new(sh: Arc<Shared>, rate: u32, dev_ch: usize) -> Callback {
        Callback {
            sh,
            rate,
            dev_ch,
            written: 0,
            anchors: Anchors { list: [Anchor::default(); ANCHORS], head: 0, len: 0 },
            started: 0,
            starving: false,
            realign: false,
        }
    }

    /// Fill `out` (interleaved f32, device channels) and publish the clock. `latency` is how
    /// long until the first frame of `out` reaches the speakers; `now_ns` is now on the
    /// shared clock.
    fn fill(&mut self, out: &mut [f32], latency: Duration, now_ns: u64) {
        self.sh.last_callback_ns.store(self.sh.now_ns() + 1, Ordering::Relaxed);
        let dev_ch = self.dev_ch;
        let frames = out.len() / dev_ch;
        let epoch = self.sh.epoch.load(Ordering::Acquire);
        let ring = &self.sh.ring;
        let mut i = 0;
        let mut starved = false;
        while i < frames {
            // Safe: the callback is the ring's only consumer.
            let Some(b) = (unsafe { ring.peek() }) else {
                starved = true;
                break;
            };
            let h = b.header;
            if h.epoch != epoch || h.rate != self.rate {
                unsafe { ring.pop() };
                continue;
            }
            let mut cur = ring.cursor();
            let mut skipped = false;
            if self.realign && h.step != 0.0 {
                // After an underrun: drop the part of this block the speakers already passed.
                if let Some(a) = self.anchors.newest().filter(|a| a.epoch == epoch) {
                    let expected = a.time_at((self.written + i as u64) as i64) as f64;
                    let at = h.time as f64 + cur as f64 * h.step;
                    let behind = ((expected - at) / h.step).floor();
                    if behind >= 1.0 {
                        let skip = behind as usize;
                        if cur + skip >= h.frames as usize {
                            unsafe { ring.pop() };
                            continue;
                        }
                        cur += skip;
                        ring.set_cursor(cur);
                        skipped = true;
                    }
                }
                self.realign = false;
            }
            if cur == 0 || skipped {
                self.started = epoch;
                let time = h.time + (cur as f64 * h.step) as i64;
                let left = h.frames - cur as u32;
                self.anchors.push(Anchor { frame: self.written + i as u64, epoch: h.epoch, time, step: h.step, frames: left, seq: h.seq });
            }
            let take = (h.frames as usize - cur).min(frames - i);
            let bch = h.channels as usize;
            for k in 0..take {
                let src = &b.samples[(cur + k) * bch..(cur + k + 1) * bch];
                let dst = &mut out[(i + k) * dev_ch..(i + k + 1) * dev_ch];
                map_channels(src, dst);
            }
            i += take;
            if cur + take == h.frames as usize {
                unsafe { ring.pop() };
            } else {
                ring.set_cursor(cur + take);
            }
        }
        if i < frames {
            out[i * dev_ch..].fill(0.0);
        }
        let playing = self.sh.playing.load(Ordering::Relaxed);
        let starving = starved && self.started == epoch && playing;
        if starving && !self.starving {
            self.sh.underruns.fetch_add(1, Ordering::Relaxed);
        }
        if starving {
            self.realign = true;
        }
        self.starving = starving;
        // The frame leaving the speakers now was written `latency` ago (negative: nothing
        // written so far has reached them yet).
        let lat_frames = (latency.as_secs_f64() * self.rate as f64) as i64;
        let audible = self.written as i64 - lat_frames;
        self.written += frames as u64;
        self.sh.latency_ns.store(latency.as_nanos() as u64, Ordering::Relaxed);
        // Where this run's timeline is at the write position (the mixer catches up to it).
        if let Some(a) = self.anchors.newest().filter(|a| a.epoch == epoch && self.started == epoch) {
            self.sh.head_time.store(a.time_at(self.written as i64), Ordering::Relaxed);
            self.sh.head_epoch.store(epoch, Ordering::Release);
        }
        let found = if audible >= 0 { self.anchors.find(audible) } else { None };
        let current = self.sh.epoch.load(Ordering::Relaxed);
        match found {
            Some(a) if a.epoch == current => {
                let end = a.frame as i64 + a.frames as i64;
                if audible < end {
                    self.sh.clock.publish(a.time_at(audible), a.step * self.rate as f64, now_ns, true);
                    self.sh.meters.audible.store(a.seq, Ordering::Release);
                } else if playing {
                    // A gap after the block (underrun): silence is coming out, but the
                    // timeline keeps moving so the picture doesn't stall with it.
                    self.sh.clock.publish(a.time_at(audible), a.step * self.rate as f64, now_ns, true);
                    self.sh.meters.audible.store(u64::MAX, Ordering::Release);
                } else {
                    // The end of a scrub snippet: hold at the block's end.
                    let t = a.time + (a.frames as f64 * a.step) as i64;
                    self.sh.clock.publish(t, 0.0, now_ns, true);
                    self.sh.meters.audible.store(u64::MAX, Ordering::Release);
                }
            }
            _ => {
                // Nothing from the current transport run is audible yet (just started,
                // seeked, or stopped): readers fall back to the commanded position.
                self.sh.clock.publish(0, 0.0, now_ns, false);
                self.sh.meters.audible.store(u64::MAX, Ordering::Release);
            }
        }
    }
}

#[inline]
fn map_channels(src: &[f32], dst: &mut [f32]) {
    match (src.len(), dst.len()) {
        (s, d) if s == d => dst.copy_from_slice(src),
        (1, _) => {
            let n = dst.len().min(2);
            dst[..n].fill(src[0]);
            dst[n..].fill(0.0);
        }
        (_, 1) => dst[0] = (src[0] + src[1]) * 0.5,
        _ => {
            dst[0] = src[0];
            dst[1] = src[1];
            dst[2..].fill(0.0);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Device thread.

fn pick_device(host: &cpal::Host, want: &Option<String>) -> Option<cpal::Device> {
    match want {
        None => host.default_output_device(),
        Some(name) => {
            let name = name.to_lowercase();
            host.output_devices().ok()?.find(|d| device_name(d).to_lowercase().contains(&name)).or_else(|| host.default_output_device())
        }
    }
}

fn build_stream(sh: &Arc<Shared>, device: &cpal::Device, want_rate: Option<u32>) -> Result<(cpal::Stream, u32, u16), cpal::Error> {
    let default = device.default_output_config()?;
    // Prefer f32 at the wanted rate with the device's channel count.
    let preferred = want_rate.and_then(|r| {
        device.supported_output_configs().ok()?.find_map(|c| {
            (c.sample_format() == cpal::SampleFormat::F32 && c.channels() == default.channels()).then(|| c.try_with_sample_rate(r)).flatten()
        })
    });
    let supported = preferred.unwrap_or(default);
    let config: cpal::StreamConfig = supported.config();
    let rate = config.sample_rate;
    let ch = config.channels;
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => build_typed::<f32>(sh, device, config),
        cpal::SampleFormat::F64 => build_typed::<f64>(sh, device, config),
        cpal::SampleFormat::I16 => build_typed::<i16>(sh, device, config),
        cpal::SampleFormat::I32 => build_typed::<i32>(sh, device, config),
        cpal::SampleFormat::I24 => build_typed::<cpal::I24>(sh, device, config),
        cpal::SampleFormat::U16 => build_typed::<u16>(sh, device, config),
        cpal::SampleFormat::U8 => build_typed::<u8>(sh, device, config),
        cpal::SampleFormat::I8 => build_typed::<i8>(sh, device, config),
        _ => {
            // Ask for f32 anyway: WASAPI converts.
            build_typed::<f32>(sh, device, config)
        }
    }?;
    Ok((stream, rate, ch))
}

fn build_typed<T: SizedSample + FromSample<f32> + Send + 'static>(sh: &Arc<Shared>, device: &cpal::Device, config: cpal::StreamConfig) -> Result<cpal::Stream, cpal::Error> {
    let rate = config.sample_rate;
    let dev_ch = config.channels as usize;
    let mut cb = Callback::new(sh.clone(), rate, dev_ch);
    // Conversion buffer for non-f32 devices, sized generously once.
    let mut conv: Vec<f32> = vec![0.0; 1 << 16];
    let err_sh = sh.clone();
    let origin = sh.origin;
    let mut boosted = false;
    device.build_output_stream(
        config,
        move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
            if !boosted {
                // cpal's own boost is behind its `realtime` feature; do it here, once.
                crate::prio::boost_audio_thread(true);
                boosted = true;
            }
            let ts = info.timestamp();
            let latency = ts.playback.duration_since(ts.callback);
            let now_ns = origin.elapsed().as_nanos() as u64;
            if std::any::TypeId::of::<T>() == std::any::TypeId::of::<f32>() {
                // Safe: T is f32.
                let out = unsafe { std::slice::from_raw_parts_mut(data.as_mut_ptr() as *mut f32, data.len()) };
                cb.fill(out, latency, now_ns);
            } else {
                let mut done = 0;
                while done < data.len() {
                    // Keep whole frames per chunk.
                    let n = (data.len() - done).min(conv.len() / dev_ch * dev_ch);
                    cb.fill(&mut conv[..n], latency, now_ns);
                    for (d, s) in data[done..done + n].iter_mut().zip(&conv[..n]) {
                        *d = T::from_sample(*s);
                    }
                    done += n;
                }
            }
        },
        move |e: cpal::Error| {
            err_sh.stream_errors.fetch_add(1, Ordering::Relaxed);
            match e.kind() {
                cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied => {}
                _ => {
                    err_sh.stream_broken.store(true, Ordering::Release);
                    err_sh.status.lock().last_error = Some(e.to_string());
                }
            }
        },
        None,
    )
}

fn device_thread(sh: Arc<Shared>, tx: Sender<Cmd>, want: Option<String>, want_rate: Option<u32>, ready: Sender<()>) {
    let host = cpal::default_host();
    let mut ready = Some(ready);
    let follow_default = want.is_none();
    while !sh.quit.load(Ordering::Acquire) {
        let Some(device) = pick_device(&host, &want) else {
            *sh.status.lock() = OutputStatus { last_error: Some("no output device".into()), ..Default::default() };
            if let Some(r) = ready.take() {
                let _ = r.send(());
            }
            sleep_unless_quit(&sh, Duration::from_secs(1));
            continue;
        };
        let id = device.id().ok();
        if !sh.ring.claim_consumer() {
            // A previous stream is still alive; wait for it to drop.
            sleep_unless_quit(&sh, Duration::from_millis(50));
            continue;
        }
        sh.stream_broken.store(false, Ordering::Release);
        let built = build_stream(&sh, &device, want_rate).or_else(|_| build_stream(&sh, &device, None)).and_then(|(s, r, c)| s.play().map(|_| (s, r, c)));
        match built {
            Ok((stream, rate, ch)) => {
                sh.device_rate.store(rate, Ordering::Relaxed);
                sh.device_channels.store(ch as u32, Ordering::Relaxed);
                {
                    let mut st = sh.status.lock();
                    st.device = device_name(&device);
                    st.sample_rate = rate;
                    st.channels = ch;
                    st.last_error = None;
                }
                let _ = tx.send(Cmd::Device { rate });
                if let Some(r) = ready.take() {
                    let _ = r.send(());
                }
                // Watch: errors, quit, and default-device changes.
                let mut last_check = Instant::now();
                loop {
                    sleep_unless_quit(&sh, Duration::from_millis(100));
                    if sh.quit.load(Ordering::Acquire) || sh.stream_broken.load(Ordering::Acquire) {
                        break;
                    }
                    if follow_default && last_check.elapsed() > Duration::from_secs(1) {
                        last_check = Instant::now();
                        let now_id = host.default_output_device().and_then(|d| d.id().ok());
                        if now_id.is_some() && now_id != id {
                            break;
                        }
                    }
                }
                drop(stream);
                sh.ring.release_consumer();
                if !sh.quit.load(Ordering::Acquire) {
                    // Give the driver a moment after a disconnect before reopening.
                    sleep_unless_quit(&sh, Duration::from_millis(200));
                }
            }
            Err(e) => {
                sh.ring.release_consumer();
                sh.status.lock().last_error = Some(e.to_string());
                if let Some(r) = ready.take() {
                    let _ = r.send(());
                }
                sleep_unless_quit(&sh, Duration::from_secs(1));
            }
        }
    }
}

fn sleep_unless_quit(sh: &Shared, d: Duration) {
    let end = Instant::now() + d;
    while Instant::now() < end && !sh.quit.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(10).min(end.saturating_duration_since(Instant::now())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mixer::tests::{graph_with, seg};
    use crate::stretch::tests::VecProvider;

    fn shared() -> Arc<Shared> {
        Arc::new(Shared {
            ring: BlockRing::new(64),
            meters: MeterBank::new(),
            clock: ClockCell::new(),
            origin: Instant::now(),
            epoch: AtomicU64::new(1),
            playing: AtomicBool::new(true),
            position: AtomicI64::new(0),
            rate_bits: AtomicU64::new(1.0f64.to_bits()),
            device_rate: AtomicU32::new(48000),
            device_channels: AtomicU32::new(2),
            latency_ns: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            skips: AtomicU64::new(0),
            head_time: AtomicI64::new(0),
            head_epoch: AtomicU64::new(0),
            stream_errors: AtomicU64::new(0),
            stream_broken: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            status: Mutex::new(OutputStatus::default()),
            last_callback_ns: AtomicU64::new(0),
            free_running: AtomicBool::new(false),
        })
    }

    fn push_block(sh: &Shared, epoch: u64, seq: u64, time: Time, value: f32) {
        let slot = unsafe { sh.ring.write_slot() }.unwrap();
        slot.header = BlockHeader {
            epoch,
            seq,
            time: time.0,
            step: FLICKS_PER_SECOND as f64 / 48000.0,
            frames: BLOCK_FRAMES as u32,
            channels: 2,
            rate: 48000,
        };
        slot.samples.fill(value);
        unsafe { sh.ring.push() };
    }

    #[test]
    fn clock_accounts_for_latency_and_blocks() {
        let sh = shared();
        let mut cb = Callback::new(sh.clone(), 48000, 2);
        let start = Time::from_secs(10.0);
        for k in 0..20 {
            push_block(&sh, 1, k, start + Time::from_samples(k as i64 * 256, 48000), k as f32);
        }
        let mut out = vec![0.0f32; 480 * 2];
        let latency = Duration::from_millis(20); // 960 frames
        // First callback: nothing audible yet (the first frame is still 20 ms away).
        cb.fill(&mut out, latency, 0);
        assert!(!sh.clock.read().3);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[2 * 256], 1.0);
        // Third callback: frame 0 (written 960 frames ago) is audible now.
        cb.fill(&mut out, latency, 0);
        cb.fill(&mut out, latency, 0);
        assert_eq!(sh.clock.read().0, start.0);
        // Fourth: frame 480.
        cb.fill(&mut out, latency, 0);
        let (t, fps, _, valid) = sh.clock.read();
        assert!(valid);
        assert_eq!(t, (start + Time::from_samples(480, 48000)).0);
        assert!((fps - FLICKS_PER_SECOND as f64).abs() < 1.0);
        // Meter history follows: frame 480 is in block 1.
        assert_eq!(sh.meters.audible.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn stale_epochs_are_skipped_and_partial_blocks_resume() {
        let sh = shared();
        let mut cb = Callback::new(sh.clone(), 48000, 2);
        push_block(&sh, 1, 0, Time::ZERO, 1.0);
        push_block(&sh, 1, 1, Time::ZERO, 1.0);
        sh.epoch.store(2, Ordering::Release);
        push_block(&sh, 2, 2, Time::ZERO, 7.0);
        push_block(&sh, 2, 3, Time::ZERO, 8.0);
        let mut out = vec![0.0f32; 100 * 2];
        cb.fill(&mut out, Duration::ZERO, 0);
        assert!(out.iter().all(|v| *v == 7.0));
        let mut out = vec![0.0f32; 200 * 2];
        cb.fill(&mut out, Duration::ZERO, 0);
        assert_eq!(out[155 * 2], 7.0);
        assert_eq!(out[156 * 2], 8.0);
        // Block 3 has 212 frames left; then the ring runs dry: silence, one underrun.
        let mut out = vec![1.0f32; 400 * 2];
        cb.fill(&mut out, Duration::ZERO, 0);
        assert_eq!(out[211 * 2], 8.0);
        assert_eq!(out[212 * 2], 0.0);
        assert_eq!(out[399 * 2 + 1], 0.0);
        assert_eq!(sh.underruns.load(Ordering::Relaxed), 1);
        // Still dry next time: the same episode, not a new underrun.
        cb.fill(&mut out, Duration::ZERO, 0);
        assert_eq!(sh.underruns.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn underrun_keeps_the_clock_running_and_sound_comes_back_in_sync() {
        let sh = shared();
        let mut cb = Callback::new(sh.clone(), 48000, 2);
        let blk = |k: i64| Time::from_samples(k * 256, 48000);
        for k in 0..2 {
            push_block(&sh, 1, k as u64, blk(k), k as f32 + 1.0);
        }
        let mut out = vec![0.0f32; 256 * 2];
        cb.fill(&mut out, Duration::ZERO, 0);
        cb.fill(&mut out, Duration::ZERO, 0);
        assert_eq!(sh.clock.read().0, blk(1).0);
        // The ring runs dry for two callbacks: silence comes out, the clock keeps moving.
        for k in 2..4 {
            cb.fill(&mut out, Duration::ZERO, 0);
            assert!(out.iter().all(|v| *v == 0.0));
            let (t, fps, _, valid) = sh.clock.read();
            assert!(valid && (fps - FLICKS_PER_SECOND as f64).abs() < 1.0, "clock stopped: {fps}");
            assert_eq!(t, blk(k).0);
        }
        assert_eq!(sh.underruns.load(Ordering::Relaxed), 1);
        // The mixer knows where the speakers are now.
        assert_eq!(sh.head_time.load(Ordering::Relaxed), blk(4).0);
        assert_eq!(sh.head_epoch.load(Ordering::Relaxed), 1);
        // Late blocks arrive from where the mixer was (2 on): the instants already gone are
        // skipped and sound resumes at block 4, in step with the clock.
        for k in 2..7 {
            push_block(&sh, 1, k as u64, blk(k), k as f32 + 1.0);
        }
        cb.fill(&mut out, Duration::ZERO, 0);
        assert!(out.iter().all(|v| *v == 5.0), "{:?}", &out[..4]);
        assert_eq!(sh.clock.read().0, blk(4).0);
        cb.fill(&mut out, Duration::ZERO, 0);
        assert!(out.iter().all(|v| *v == 6.0));
        assert_eq!(sh.clock.read().0, blk(5).0);
        assert_eq!(sh.underruns.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn mixer_catches_up_only_after_an_underrun() {
        let sh = shared();
        let rate = 48000u32;
        let mut tr = Transport { active: true, pos: 48000.0, rate: 1.0, epoch: 3, until: None };
        sh.head_epoch.store(3, Ordering::Relaxed);
        // The speakers are exactly where the transport is: an empty ring drained on time.
        sh.head_time.store(Time::from_secs(1.0).0, Ordering::Relaxed);
        assert!(!catch_up(&sh, &mut tr, rate));
        assert_eq!(tr.pos, 48000.0);
        // Silence went out for half a second: jump to the speakers plus two blocks.
        sh.head_time.store(Time::from_secs(1.5).0, Ordering::Relaxed);
        assert!(catch_up(&sh, &mut tr, rate));
        assert_eq!(tr.pos, 72000.0 + 512.0);
        assert_eq!(sh.skips.load(Ordering::Relaxed), 1);
        // Another run's position, a scrub snippet, or a ring with audio left: no jump.
        tr.epoch = 4;
        tr.pos = 0.0;
        assert!(!catch_up(&sh, &mut tr, rate));
        tr.epoch = 3;
        tr.until = Some(1e9);
        assert!(!catch_up(&sh, &mut tr, rate));
        tr.until = None;
        push_block(&sh, 3, 0, Time::ZERO, 0.0);
        assert!(!catch_up(&sh, &mut tr, rate));
    }

    #[test]
    fn channel_mapping() {
        let mut d = [9.0f32; 6];
        map_channels(&[0.25, 0.5], &mut d);
        assert_eq!(d, [0.25, 0.5, 0.0, 0.0, 0.0, 0.0]);
        let mut d = [9.0f32; 1];
        map_channels(&[0.25, 0.75], &mut d);
        assert_eq!(d, [0.5]);
        let mut d = [9.0f32; 2];
        map_channels(&[0.3], &mut d);
        assert_eq!(d, [0.3, 0.3]);
    }

    /// The mixer thread plus a fake device callback driven on a fake clock: playback renders
    /// the timeline in order, and the clock tracks it through a seek.
    #[test]
    fn mixer_thread_feeds_callback_in_order() {
        let sh = shared();
        sh.playing.store(false, Ordering::Relaxed);
        let data: Vec<f32> = (0..48000 * 3).map(|i| i as f32 / 1e6).collect();
        let provider: Arc<dyn AudioProvider> = Arc::new(VecProvider { data, channels: 1 });
        let (tx, rx) = unbounded();
        let shm = sh.clone();
        let th = std::thread::spawn(move || mixer_thread(shm, provider, rx, Duration::from_millis(40)));
        tx.send(Cmd::Graph(Box::new(graph_with(vec![seg(1, 1, 0.0, 3.0, 0.0)], vec![])))).unwrap();
        let start = Time::from_secs(1.0);
        sh.epoch.store(5, Ordering::Release);
        sh.playing.store(true, Ordering::Release);
        tx.send(Cmd::Play { at: start, rate: 1.0, epoch: 5, until: None }).unwrap();
        let mut cb = Callback::new(sh.clone(), 48000, 2);
        let mut got = Vec::new();
        let mut out = vec![0.0f32; 441 * 2];
        let t0 = Instant::now();
        while got.len() < 48000 && t0.elapsed() < Duration::from_secs(10) {
            // 3 queued blocks always cover a 441-frame callback, even mid-block.
            if sh.ring.len() < 3 {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            cb.fill(&mut out, Duration::ZERO, 0);
            got.extend(out.chunks(2).map(|f| f[0]));
        }
        // Skip leading silence from callbacks that ran before the first block arrived.
        let first = got.iter().position(|v| *v != 0.0).unwrap();
        let s0 = (got[first] * 1e6).round() as i64;
        assert_eq!(s0, 48000, "playback starts at 1 s");
        for (k, v) in got[first..first + 20000].iter().enumerate() {
            assert_eq!((v * 1e6).round() as i64, s0 + k as i64, "frame {k} out of order");
        }
        sh.quit.store(true, Ordering::Release);
        let _ = tx.send(Cmd::Stop);
        th.join().unwrap();
    }

    /// No device takes the audio: after `DEVICE_STALL` the mixer keeps time itself, so the
    /// meters show the block playing now and the clock follows the wall clock.
    #[test]
    fn meters_and_clock_run_without_a_device() {
        let sh = shared();
        let data: Vec<f32> = vec![0.25; 48000 * 5];
        let provider: Arc<dyn AudioProvider> = Arc::new(VecProvider { data, channels: 1 });
        let (tx, rx) = unbounded();
        let shm = sh.clone();
        let th = std::thread::spawn(move || mixer_thread(shm, provider, rx, Duration::from_millis(40)));
        tx.send(Cmd::Graph(Box::new(graph_with(vec![seg(1, 1, 0.0, 5.0, 0.0)], vec![])))).unwrap();
        sh.epoch.store(3, Ordering::Release);
        sh.playing.store(true, Ordering::Release);
        sh.position.store(0, Ordering::Relaxed);
        let t0 = Instant::now();
        tx.send(Cmd::Play { at: Time::ZERO, rate: 1.0, epoch: 3, until: None }).unwrap();
        std::thread::sleep(Duration::from_millis(900));
        assert!(sh.free_running.load(Ordering::Relaxed), "free-running with no callback");
        let snap = sh.meters.snapshot();
        assert!(snap.playing, "meters read the block playing now");
        assert!(snap.master.peak_db[0] > -20.0, "the 0.25 signal shows on the master meter: {:?}", snap.master.peak_db);
        let c = read_clock(&sh);
        let wall = t0.elapsed().as_secs_f64();
        assert!((c.time.secs() - wall).abs() < 0.15, "clock {} vs wall {wall}", c.time.secs());
        // Stop clears the audible block.
        tx.send(Cmd::Stop).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(!sh.free_running.load(Ordering::Relaxed));
        sh.quit.store(true, Ordering::Release);
        let _ = tx.send(Cmd::Stop);
        th.join().unwrap();
    }

    /// Opens the real default device and plays silence (an empty timeline): checks the stream
    /// builds, the clock follows the wall clock smoothly, and nothing underruns. Silent, but
    /// still ignored by default because it needs a sound card:
    /// `cargo test -p razor-audio -- --ignored real_device_silent_clock --nocapture`.
    #[test]
    #[ignore]
    fn real_device_silent_clock() {
        let out = AudioOutput::start(Arc::new(crate::SilentProvider), OutputConfig::default());
        let st = out.status();
        println!("device: {:?}", st);
        assert!(st.sample_rate > 0, "no device opened: {:?}", st.last_error);
        out.set_graph(graph_with(vec![seg(1, 1, 0.0, 30.0, 0.0)], vec![]));
        let start = Time::from_secs(5.0);
        out.play(start, 1.0);
        let t0 = Instant::now();
        // Wait for sound to reach the speakers.
        while !(out.clock().time > start) && t0.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let first_audible = t0.elapsed();
        let (w0, c0) = (Instant::now(), out.clock().time);
        let mut last = c0;
        let mut worst_step = 0.0f64;
        while w0.elapsed() < Duration::from_millis(1500) {
            std::thread::sleep(Duration::from_millis(5));
            let c = out.clock().time;
            assert!(c >= last, "clock went backwards: {last} -> {c}");
            worst_step = worst_step.max((c - last).secs());
            last = c;
        }
        let wall = w0.elapsed().as_secs_f64();
        let moved = (last - c0).secs();
        let st = out.status();
        println!(
            "first audible after {:.1} ms; clock moved {moved:.4} s in {wall:.4} s wall; worst 5 ms step {:.1} ms; latency {:?}; underruns {}",
            first_audible.as_secs_f64() * 1000.0,
            worst_step * 1000.0,
            st.device_latency,
            st.underruns
        );
        assert!((moved - wall).abs() < 0.02, "clock drift: {moved} vs {wall}");
        assert!(worst_step < 0.03, "clock jumps {worst_step}");
        let paused = out.pause();
        assert!(!out.clock().playing);
        assert_eq!(out.clock().time, paused);
        assert_eq!(st.underruns, 0);
    }

    /// Plays a short beep on the default device. Makes noise, so it's ignored by default:
    /// `cargo test -p razor-audio -- --ignored real_device_beep`.
    #[test]
    #[ignore]
    fn real_device_beep() {
        struct Beep;
        impl AudioProvider for Beep {
            fn read(&self, _: &razor_core::AudioSource, t: Time, frames: usize, rate: u32, ch: u16, out: &mut [f32]) -> usize {
                let s0 = t.samples(rate);
                for i in 0..frames {
                    let v = 0.2 * (2.0 * std::f32::consts::PI * 880.0 * (s0 + i as i64) as f32 / rate as f32).sin();
                    for c in 0..ch as usize {
                        out[i * ch as usize + c] = v;
                    }
                }
                frames
            }
        }
        let out = AudioOutput::start(Arc::new(Beep), OutputConfig::default());
        println!("status: {:?}", out.status());
        out.set_graph(graph_with(vec![seg(1, 1, 0.0, 0.5, 0.0)], vec![]));
        out.play(Time::ZERO, 1.0);
        std::thread::sleep(Duration::from_millis(300));
        let c = out.clock();
        println!("clock after 300 ms: {:?} meters {:?}", c, out.meters().master);
        assert!(c.playing && c.time > Time::from_millis(150) && c.time < Time::from_millis(350));
        std::thread::sleep(Duration::from_millis(400));
        out.pause();
        println!("status: {:?}", out.status());
        assert_eq!(out.status().underruns, 0);
    }

    /// Media recorded at 44.1 kHz, delivered by an ideal resampler at whatever rate the mixer
    /// asks for. Each sample's value encodes its exact source time (a 4 s sawtooth from 0 to
    /// 0.5, under the master safety limiter).
    struct Media44k;

    impl AudioProvider for Media44k {
        fn read(&self, _s: &razor_core::AudioSource, t: Time, frames: usize, rate: u32, ch: u16, out: &mut [f32]) -> usize {
            let step = Time::from_samples(1, rate).0;
            for i in 0..frames {
                let flicks = t.0 + i as i64 * step;
                // Native 44.1 kHz position (flicks are exact at 44.1 kHz: 16000 per sample).
                let native = flicks as f64 / 16000.0;
                let v = ((native / 44100.0).rem_euclid(4.0) / 8.0) as f32;
                for c in 0..ch as usize {
                    out[i * ch as usize + c] = v;
                }
            }
            frames
        }
    }

    /// An hour of playback through the transport, the mixer, the ring and the device callback,
    /// on 23.976 and 29.97 fps timelines cut every 7 frames from all over a 44.1 kHz source:
    /// every sample at the speakers is the right source sample (within the half sample a
    /// non-integer frame boundary allows), the error doesn't grow, and the clock reports
    /// exactly the timeline instant being heard.
    #[test]
    fn an_hour_of_playback_does_not_drift() {
        for fps in [razor_core::Rate::FPS_23_976, razor_core::Rate::FPS_29_97] {
            let rate = 48000u32;
            let spf = fps.frame_duration().0 as f64 * rate as f64 / FLICKS_PER_SECOND as f64;
            let hour_frames = (3600.0 * fps.fps()).ceil() as i64 + 30;
            let clip_frames = 7i64;
            let mut segs = Vec::new();
            let mut clips = Vec::new();
            let mut f = 0;
            let mut k = 0u64;
            while f < hour_frames {
                let mut s = seg(k + 1, 1, 0.0, 0.0, 0.0);
                s.start = Time::from_frames(f, fps);
                s.duration = Time::from_frames(f + clip_frames, fps) - s.start;
                let src_frame = 100 + (k as i64 * 37) % 5000;
                s.source_in = Time::from_frames(src_frame, fps);
                clips.push((f as f64 * spf, src_frame as f64 * spf));
                segs.push(s);
                f += clip_frames;
                k += 1;
            }
            let mut g = graph_with(segs, vec![]);
            g.channels = 1;
            let mut mixer = Mixer::new(rate, 1);
            mixer.set_graph(&g);
            let start = Time::from_frames(11, fps);
            let mut tr = Transport { active: true, pos: start.0 as f64 * rate as f64 / FLICKS_PER_SECOND as f64, rate: 1.0, epoch: 1, until: None };
            let sh = shared();
            let mut cb = Callback::new(sh.clone(), rate, 1);
            let mut shuttle = vec![0.0f32; (BLOCK_FRAMES as f64 * MAX_SHUTTLE_AUDIO) as usize * BLOCK_CHANNELS + 8];
            let mut block = vec![0.0f32; BLOCK_FRAMES * BLOCK_CHANNELS];
            let latency = Duration::from_millis(10);
            let lat_frames = 480i64;
            let mut out = vec![0.0f32; 480];
            // The full hour in release builds (about 15 s per frame rate); ten minutes in debug.
            let secs = if cfg!(debug_assertions) { 600 } else { 3600 };
            let total = secs * rate as i64;
            let mut heard = 0i64;
            let mut seq = 0u64;
            let (mut worst, mut first_min, mut last_min) = (0.0f64, (0.0f64, 0usize), (0.0f64, 0usize));
            // Playback starts on the timeline sample nearest the (between-samples) start frame.
            let start_s = (start.0 as f64 * rate as f64 / FLICKS_PER_SECOND as f64).round();
            while heard < total {
                let h = transport_block(&mut tr, &mut mixer, &Media44k, rate, 1, &mut shuttle, &mut block, seq);
                seq += 1;
                let slot = unsafe { sh.ring.write_slot() }.unwrap();
                slot.header = h;
                slot.samples[..BLOCK_FRAMES].copy_from_slice(&block[..BLOCK_FRAMES]);
                unsafe { sh.ring.push() };
                while sh.ring.len() >= 3 {
                    let written = cb.written as i64;
                    cb.fill(&mut out, latency, 0);
                    // The clock names the timeline instant of the frame at the speakers.
                    let (t, fps_now, _, valid) = sh.clock.read();
                    let audible = written - lat_frames;
                    if audible >= 0 {
                        assert!(valid);
                        assert_eq!(t, start.0 + audible * Time::from_samples(1, rate).0, "{fps:?}: clock off after {audible} frames");
                        assert_eq!(fps_now, FLICKS_PER_SECOND as f64);
                    }
                    // Each output frame plays the source sample its timeline instant maps to.
                    for (i, v) in out.iter().enumerate() {
                        let ts = start_s + (written + i as i64) as f64;
                        let c = clips.partition_point(|(cs, _)| *cs <= ts) - 1;
                        let want = clips[c].1 + (ts - clips[c].0);
                        let period = 4.0 * rate as f64;
                        let got = *v as f64 * 2.0 * period;
                        let mut err = (got - want).rem_euclid(period);
                        if err > period / 2.0 {
                            err -= period;
                        }
                        // Skip the sawtooth's wrap, where the encoding itself jumps.
                        let phase = want.rem_euclid(period);
                        if phase < 2.0 || phase > period - 2.0 {
                            continue;
                        }
                        worst = worst.max(err.abs());
                        let n = written + i as i64;
                        if n < 60 * rate as i64 {
                            first_min = (first_min.0 + err, first_min.1 + 1);
                        } else if n >= total - 60 * rate as i64 {
                            last_min = (last_min.0 + err, last_min.1 + 1);
                        }
                    }
                    heard = written + 480;
                }
            }
            let drift = last_min.0 / last_min.1 as f64 - first_min.0 / first_min.1 as f64;
            println!("{fps:?}: worst error {worst:.3} samples, mean error drift over the hour {drift:.4} samples");
            assert!(worst <= 0.52, "{fps:?}: a sample played {worst} samples away from its source position");
            assert!(drift.abs() < 0.01, "{fps:?}: audio drifted {drift} samples in an hour");
        }
    }
}
