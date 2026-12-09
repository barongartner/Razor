//! `Engine`: the UI-facing handle. Every method returns immediately: commands go to the engine
//! thread over a channel, and reads come from a snapshot the engine thread publishes after each
//! tick (a mutex held for a pointer copy, never across decode or render work).

use crate::sched::{Cmd, Core, CoreParts, Published};
use crate::*;
use crossbeam_channel::{Receiver, Sender, bounded, select, unbounded};
use parking_lot::Mutex;
use razor_core::TimeRange;
use std::marker::PhantomData;
use std::thread::JoinHandle;

pub use crate::sched::Presented;

#[derive(Clone)]
pub struct EngineConfig {
    /// Composited-frame cache budget in bytes (GPU memory the cached frames pin).
    pub cache_bytes: usize,
    /// Preview resolution while playing or scrubbing (1.0 full, 0.5 half, 0.25 quarter).
    pub playback_scale: f32,
    /// Preview resolution while paused.
    pub paused_scale: f32,
    /// Play around: how far before and after the playhead.
    pub preroll: Time,
    pub postroll: Time,
    /// Called on the engine thread every time a new frame is presented (request a repaint).
    pub on_present: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            cache_bytes: 768 << 20,
            playback_scale: 0.5,
            paused_scale: 1.0,
            preroll: Time::from_secs(2.0),
            postroll: Time::from_secs(2.0),
            on_present: None,
        }
    }
}

/// One monitor's playback engine (program or source). `D` is the decoder, `O` the compositor's
/// output frame handle; the app names the pair once with a type alias.
pub struct Engine<D: DecodeService, O: FrameHandle> {
    tx: Sender<Cmd>,
    shared: Arc<Mutex<Published<O>>>,
    join: Option<JoinHandle<()>>,
    _d: PhantomData<fn() -> D>,
}

impl<D: DecodeService, O: FrameHandle> Engine<D, O> {
    /// Start an engine thread. `render` comes from the shared `RenderThread`; `audio` is the
    /// master clock when present; `encoders` enables render previews.
    pub fn new(
        cfg: EngineConfig,
        decoder: Arc<D>,
        render: RenderHandle<D::Frame, O>,
        audio: Option<Arc<dyn AudioOut>>,
        encoders: Option<Arc<dyn PreviewEncoderFactory<O>>>,
    ) -> Engine<D, O> {
        Engine::with_time(cfg, decoder, render, audio, encoders, Arc::new(SystemTime::new()))
    }

    /// Same, on a custom time source (tests).
    pub fn with_time(
        cfg: EngineConfig,
        decoder: Arc<D>,
        render: RenderHandle<D::Frame, O>,
        audio: Option<Arc<dyn AudioOut>>,
        encoders: Option<Arc<dyn PreviewEncoderFactory<O>>>,
        time: Arc<dyn TimeSource>,
    ) -> Engine<D, O> {
        let (tx, cmd_rx) = unbounded();
        let (decode_tx, decode_rx) = unbounded();
        let (render_tx, render_rx) = unbounded();
        let (internal_tx, internal_rx) = unbounded();
        let shared = Arc::new(Mutex::new(Published::default()));
        let core = Core::new(CoreParts {
            time,
            decoder,
            render,
            audio,
            encoders,
            decode_tx,
            render_tx,
            internal_tx,
            publish: shared.clone(),
            on_present: cfg.on_present.clone(),
            cache_bytes: cfg.cache_bytes,
            play_scale: cfg.playback_scale,
            paused_scale: cfg.paused_scale,
            around: (cfg.preroll, cfg.postroll),
        });
        let join = std::thread::Builder::new()
            .name("razor-engine".into())
            .spawn(move || run(core, cmd_rx, decode_rx, render_rx, internal_rx))
            .expect("spawn engine thread");
        Engine { tx, shared, join: Some(join), _d: PhantomData }
    }

    fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }

    // --- what to show ---

    /// Swap in a new project revision. Cheap: frames the edit didn't change stay cached.
    pub fn set_project(&self, p: Arc<Project>) {
        self.send(Cmd::SetProject(p));
    }
    /// Program monitor: play this sequence. Each target remembers its own playhead.
    pub fn set_sequence(&self, s: SequenceId) {
        self.send(Cmd::SetTarget(Some(Target::Sequence(s))));
    }
    /// Source monitor: play this bin item.
    pub fn set_source(&self, m: MediaId) {
        self.send(Cmd::SetTarget(Some(Target::Source(m))));
    }
    pub fn set_target(&self, t: Option<Target>) {
        self.send(Cmd::SetTarget(t));
    }

    // --- transport ---

    pub fn seek(&self, t: Time) {
        {
            let mut s = self.shared.lock();
            s.playhead = t.clamp(Time::ZERO, s.duration.max(Time::ZERO));
        }
        self.send(Cmd::Seek(t));
    }
    pub fn play(&self) {
        self.send(Cmd::Play);
    }
    pub fn pause(&self) {
        self.send(Cmd::Pause);
    }
    pub fn toggle_play(&self) {
        self.send(Cmd::Toggle);
    }
    /// J, K or L pressed or released (key repeat is fine to forward or drop).
    pub fn shuttle(&self, key: ShuttleKey, pressed: bool) {
        self.send(Cmd::Key(key, pressed));
    }
    /// Frame step; pauses.
    pub fn step(&self, frames: i64) {
        self.send(Cmd::Step(frames));
    }
    pub fn set_loop(&self, on: bool) {
        self.send(Cmd::SetLoop(on));
    }
    /// Loop this range instead of mark in to mark out.
    pub fn set_loop_range(&self, r: Option<TimeRange>) {
        self.send(Cmd::SetLoopRange(r));
    }
    pub fn play_around(&self) {
        self.send(Cmd::PlayAround);
    }
    pub fn play_in_to_out(&self) {
        self.send(Cmd::PlayInToOut);
    }
    /// The user is dragging the playhead to `t`. Call on every mouse move.
    pub fn scrub(&self, t: Time) {
        {
            let mut s = self.shared.lock();
            s.playhead = t.clamp(Time::ZERO, s.duration.max(Time::ZERO));
        }
        self.send(Cmd::ScrubTo(t));
    }
    /// Mouse released: the exact frame follows.
    pub fn end_scrub(&self) {
        self.send(Cmd::ScrubEnd);
    }

    // --- settings ---

    pub fn set_preview_scale(&self, playing: f32, paused: f32) {
        self.send(Cmd::SetScale { playing, paused });
    }
    pub fn set_cache_budget(&self, bytes: usize) {
        self.send(Cmd::SetCacheBudget(bytes));
    }

    // --- render previews ---

    /// Render `range` (or every heavy range when None) of the current sequence to preview
    /// files. Runs while playback is paused; playback picks the files up as they finish.
    pub fn render_previews(&self, range: Option<TimeRange>) {
        self.send(Cmd::RenderPreviews(range));
    }
    pub fn cancel_previews(&self) {
        self.send(Cmd::CancelPreviews);
    }
    /// Delete every render-preview file of this project's cache.
    pub fn clear_previews(&self) {
        self.send(Cmd::ClearPreviews);
    }

    // --- reads (never block) ---

    pub fn playhead(&self) -> Time {
        self.shared.lock().playhead
    }
    pub fn is_playing(&self) -> bool {
        self.shared.lock().mode == Mode::Playing
    }
    pub fn mode(&self) -> Mode {
        self.shared.lock().mode
    }
    /// Signed play speed (0 when paused).
    pub fn speed(&self) -> f64 {
        self.shared.lock().speed
    }
    pub fn duration(&self) -> Time {
        self.shared.lock().duration
    }
    pub fn looping(&self) -> bool {
        self.shared.lock().looping
    }
    /// The frame on screen and its start time.
    pub fn latest_frame(&self) -> Option<(O, Time)> {
        self.shared.lock().latest.as_ref().map(|p| (p.frame.clone(), p.time))
    }
    pub fn latest(&self) -> Option<Presented<O>> {
        self.shared.lock().latest.clone()
    }
    pub fn stats(&self) -> Stats {
        self.shared.lock().stats.clone()
    }
    /// Ranges that dropped frames at 1x (the timeline's red render bar).
    pub fn heavy_ranges(&self) -> Vec<TimeRange> {
        self.shared.lock().heavy.clone()
    }
    /// Ranges that play from render-preview files (the green render bar).
    pub fn rendered_ranges(&self) -> Vec<TimeRange> {
        self.shared.lock().rendered.clone()
    }

    /// Wait until the engine thread has handled everything sent so far. Blocks: tests and
    /// hand-offs only, never on the UI thread during playback.
    pub fn flush(&self) {
        let (tx, rx) = bounded(1);
        self.send(Cmd::Sync(tx));
        let _ = rx.recv_timeout(Duration::from_secs(5));
    }
}

impl<D: DecodeService, O: FrameHandle> Drop for Engine<D, O> {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn run<D: DecodeService, O: FrameHandle>(
    mut core: Core<D, O>,
    cmd_rx: Receiver<Cmd>,
    decode_rx: Receiver<DecodeResult<D::Frame>>,
    render_rx: Receiver<RenderDone<O>>,
    internal_rx: Receiver<crate::sched::Internal>,
) {
    let mut alive = true;
    while alive {
        let timeout = core.next_wake(core.now()).unwrap_or(Duration::from_secs(3600));
        select! {
            recv(cmd_rx) -> m => match m {
                Ok(c) => alive = core.command(c),
                Err(_) => alive = false,
            },
            recv(decode_rx) -> m => if let Ok(r) = m { core.on_decoded(r) },
            recv(render_rx) -> m => if let Ok(r) = m { core.on_rendered(r) },
            recv(internal_rx) -> m => if let Ok(r) = m { core.on_internal(r) },
            default(timeout) => {},
        }
        while alive {
            match cmd_rx.try_recv() {
                Ok(c) => alive = core.command(c),
                Err(_) => break,
            }
        }
        while let Ok(r) = decode_rx.try_recv() {
            core.on_decoded(r);
        }
        while let Ok(r) = render_rx.try_recv() {
            core.on_rendered(r);
        }
        while let Ok(r) = internal_rx.try_recv() {
            core.on_internal(r);
        }
        if alive {
            core.tick();
        }
    }
}
