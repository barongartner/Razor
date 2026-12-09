//! `Runtime`: what the app creates. It owns the decode pool, the audio output, the render
//! thread with its compositor slot, and the program and source monitor engines.
//!
//! One audio output serves both engines (`AudioPort`): only one monitor plays at a time, and
//! the one that starts playing takes the device over. `play_source` and `play` pause the other
//! engine first, so the picture that isn't heard doesn't keep running either.

use crate::audio::{AudioPort, ProgramAudio};
use crate::cpu::CpuCompositor;
use crate::decode::{DecodeHub, MediaDecoder, MediaFrame};
#[cfg(feature = "gpu")]
use crate::gpu::{GpuCompositor, GpuFrame, GpuStats};
use crate::handle::CpuFrame;
use parking_lot::Mutex;
use razor_audio::OutputConfig;
use razor_core::{MediaId, Project, SequenceId, Time};
use razor_engine::{
    AudioOut, Compositor, DecodedFrame, Engine, EngineConfig, FrameHandle, FrameSet, Mode, Presented, PreviewEncoderFactory, RenderThread,
    ShuttleKey, Stats,
};
#[cfg(feature = "gpu")]
use razor_gpu::Gpu;
use razor_media::{DEFAULT_FRAME_CACHE_BYTES, PoolConfig};
use std::sync::Arc;

#[derive(Clone)]
pub struct RuntimeConfig {
    pub pool: PoolConfig,
    /// Decoded-frame cache (CPU memory) shared by every engine.
    pub frame_cache_bytes: usize,
    /// Both engines use it (composited-frame cache, preview scales, play-around).
    pub engine: EngineConfig,
    /// Sound output (one, shared by both engines). None: no audio at all, the engines run on
    /// the wall clock.
    pub audio: Option<OutputConfig>,
    /// Decode and mix as usual but send silence to the device (tests on a PC with speakers).
    pub mute: bool,
    /// Make the source monitor engine (it shares the audio output with the program).
    pub source_monitor: bool,
    /// Ask Windows for 1 ms timer resolution while the runtime lives, so the engine wakes on
    /// frame boundaries instead of the default 15.6 ms ticks.
    pub fine_timer: bool,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        RuntimeConfig {
            pool: PoolConfig::default(),
            frame_cache_bytes: DEFAULT_FRAME_CACHE_BYTES,
            engine: EngineConfig::default(),
            audio: Some(OutputConfig::default()),
            mute: false,
            source_monitor: true,
            fine_timer: true,
        }
    }
}

type DynCompositor<O> = Box<dyn Compositor<Input = MediaFrame, Output = O>>;

/// GPU memory for composited frames the monitor that isn't playing keeps (its paused frame and
/// a few neighbours). The one playing gets `EngineConfig::cache_bytes`. With the full budget
/// (768 MB) on both, the 2 GB R7 ran out of memory once both monitors had played a clip, and
/// every frame after that failed to draw.
pub const IDLE_CACHE_BYTES: usize = 96 << 20;

/// The render thread's compositor, swappable while everything runs. Empty until the app fills
/// it; frames rendered while it's empty fail (the engine shows nothing for them).
pub struct CompositorSlot<O> {
    inner: Arc<Mutex<Option<DynCompositor<O>>>>,
}

impl<O> Clone for CompositorSlot<O> {
    fn clone(&self) -> Self {
        CompositorSlot { inner: self.inner.clone() }
    }
}

impl<O: FrameHandle> CompositorSlot<O> {
    pub fn empty() -> CompositorSlot<O> {
        CompositorSlot { inner: Arc::new(Mutex::new(None)) }
    }
    /// Put a compositor in (waits for the frame being drawn). Returns the old one.
    pub fn set(&self, c: Option<DynCompositor<O>>) -> Option<DynCompositor<O>> {
        std::mem::replace(&mut *self.inner.lock(), c)
    }
    pub fn is_empty(&self) -> bool {
        self.inner.lock().is_none()
    }
}

impl<O: FrameHandle> Compositor for CompositorSlot<O> {
    type Input = MediaFrame;
    type Output = O;

    fn render(&mut self, graph: &razor_core::FrameGraph, frames: &FrameSet<MediaFrame>, scale: f32) -> anyhow::Result<O> {
        match self.inner.lock().as_mut() {
            Some(c) => c.render(graph, frames, scale),
            None => anyhow::bail!("no compositor yet"),
        }
    }

    fn render_single(&mut self, frame: Option<&DecodedFrame<MediaFrame>>, width: u32, height: u32) -> anyhow::Result<O> {
        match self.inner.lock().as_mut() {
            Some(c) => c.render_single(frame, width, height),
            None => anyhow::bail!("no compositor yet"),
        }
    }
}

/// The playback stack. `O` is the compositor's output frame (`CpuFrame` for the fallback,
/// `GpuFrame` for razor-render).
pub struct Runtime<O: FrameHandle> {
    // Engines first: dropping them stops their threads and their audio before the rest goes.
    program: Engine<MediaDecoder, O>,
    source: Option<Engine<MediaDecoder, O>>,
    render: RenderThread<MediaFrame, O>,
    slot: CompositorSlot<O>,
    audio: Option<Arc<ProgramAudio>>,
    ports: Vec<Arc<AudioPort>>,
    hub: Arc<DecodeHub>,
    project: Mutex<Option<Arc<Project>>>,
    engine_cache_bytes: usize,
    /// The source monitor is the one playing (or last played); it has the big cache budget.
    source_active: std::sync::atomic::AtomicBool,
    #[cfg(feature = "gpu")]
    gpu_stats: Mutex<Option<Arc<Mutex<GpuStats>>>>,
    _timer: Option<crate::timer::FineTimer>,
}

impl<O: FrameHandle> Runtime<O> {
    /// Start everything with an empty compositor slot.
    pub fn new(cfg: RuntimeConfig) -> Runtime<O> {
        Runtime::with_previews(cfg, None)
    }

    /// Same, with razor-export's render-preview encoder for the program monitor.
    pub fn with_previews(cfg: RuntimeConfig, encoders: Option<Arc<dyn PreviewEncoderFactory<O>>>) -> Runtime<O> {
        let timer = cfg.fine_timer.then(crate::timer::FineTimer::new);
        let hub = DecodeHub::new(cfg.pool.clone(), cfg.frame_cache_bytes);
        let slot = CompositorSlot::empty();
        let render = RenderThread::spawn(slot.clone());
        let audio = cfg.audio.clone().map(|c| Arc::new(ProgramAudio::start(c, cfg.mute)));
        let ports = audio.as_ref().map(|a| AudioPort::split(a.clone(), 2)).unwrap_or_default();
        let port = |i: usize| ports.get(i).map(|p| p.clone() as Arc<dyn AudioOut>);
        let program = Engine::new(cfg.engine.clone(), hub.decoder(), render.handle(), port(0), encoders);
        let source = cfg.source_monitor.then(|| Engine::new(cfg.engine.clone(), hub.decoder(), render.handle(), port(1), None));
        if let Some(s) = &source {
            s.set_cache_budget(IDLE_CACHE_BYTES.min(cfg.engine.cache_bytes));
        }
        Runtime {
            program,
            source,
            render,
            slot,
            audio,
            ports,
            hub,
            project: Mutex::new(None),
            engine_cache_bytes: cfg.engine.cache_bytes,
            source_active: std::sync::atomic::AtomicBool::new(false),
            #[cfg(feature = "gpu")]
            gpu_stats: Mutex::new(None),
            _timer: timer,
        }
    }

    /// Fill (or replace) the compositor. Frames the old one drew are thrown away and redrawn.
    pub fn set_compositor<C: Compositor<Input = MediaFrame, Output = O>>(&self, c: C) {
        self.slot.set(Some(Box::new(c)));
        self.redraw();
    }

    /// Empty the slot (the GPU went away); frames fail until a compositor is back.
    pub fn take_compositor(&self) -> Option<Box<dyn Compositor<Input = MediaFrame, Output = O>>> {
        self.slot.set(None)
    }

    /// Throw away composited frames and draw again (after a compositor change).
    pub fn redraw(&self) {
        for e in self.engines() {
            e.set_cache_budget(0);
        }
        self.apply_budgets();
        // A fresh Arc makes the engines forget frames that failed with the old compositor.
        let cur = self.project.lock().clone();
        if let Some(p) = cur {
            let p = Arc::new((*p).clone());
            *self.project.lock() = Some(p.clone());
            for e in self.engines() {
                e.set_project(p.clone());
            }
        }
    }

    fn engines(&self) -> impl Iterator<Item = &Engine<MediaDecoder, O>> {
        std::iter::once(&self.program).chain(self.source.as_ref())
    }

    /// The monitor about to play gets the full composited-frame budget, the other one keeps
    /// `IDLE_CACHE_BYTES` (its oldest frames go now).
    fn focus(&self, source: bool) {
        let source = source && self.source.is_some();
        if self.source_active.swap(source, std::sync::atomic::Ordering::AcqRel) != source {
            self.apply_budgets();
        }
    }

    fn apply_budgets(&self) {
        let full = self.engine_cache_bytes;
        let idle = IDLE_CACHE_BYTES.min(full);
        let source = self.source_active.load(std::sync::atomic::Ordering::Acquire);
        self.program.set_cache_budget(if source { idle } else { full });
        if let Some(s) = &self.source {
            s.set_cache_budget(if source { full } else { idle });
        }
    }

    /// A new project revision (after every History commit, undo and redo).
    pub fn set_project(&self, p: Arc<Project>) {
        self.hub.set_project(&p);
        *self.project.lock() = Some(p.clone());
        for e in self.engines() {
            e.set_project(p.clone());
        }
    }

    pub fn project(&self) -> Option<Arc<Project>> {
        self.project.lock().clone()
    }

    /// The program monitor plays this sequence.
    pub fn set_sequence(&self, s: SequenceId) {
        self.program.set_sequence(s);
    }
    /// The source monitor shows this bin item (no-op without a source monitor).
    pub fn set_source(&self, m: MediaId) {
        if let Some(e) = &self.source {
            e.set_source(m);
        }
    }

    pub fn program(&self) -> &Engine<MediaDecoder, O> {
        &self.program
    }
    pub fn source(&self) -> Option<&Engine<MediaDecoder, O>> {
        self.source.as_ref()
    }
    /// The audio output (both engines play through it; the meters show whichever plays).
    pub fn program_audio(&self) -> Option<&Arc<ProgramAudio>> {
        self.audio.as_ref()
    }
    /// The same output as `program_audio` (there's one), while the source monitor exists.
    pub fn source_audio(&self) -> Option<&Arc<ProgramAudio>> {
        self.source.as_ref().and(self.audio.as_ref())
    }
    /// True while the source monitor's engine has the audio output.
    pub fn source_has_audio(&self) -> bool {
        self.ports.get(1).is_some_and(|p| p.owns())
    }
    pub fn decode(&self) -> &Arc<DecodeHub> {
        &self.hub
    }
    pub fn render_thread(&self) -> &RenderThread<MediaFrame, O> {
        &self.render
    }

    // --- program transport ---

    /// Play the program (pauses the source monitor: one engine plays at a time).
    pub fn play(&self) {
        // Unconditionally: a play command still on its way wouldn't show in `is_playing` yet.
        if let Some(s) = &self.source {
            s.pause();
        }
        self.focus(false);
        self.program.play();
    }

    // --- source transport ---

    /// Play the source monitor (pauses the program). It takes the audio output over.
    pub fn play_source(&self) {
        let Some(s) = &self.source else { return };
        self.program.pause();
        self.focus(true);
        s.play();
    }
    pub fn pause_source(&self) {
        if let Some(s) = &self.source {
            s.pause();
        }
    }
    pub fn seek_source(&self, t: Time) {
        if let Some(s) = &self.source {
            s.seek(t);
        }
    }
    pub fn pause(&self) {
        self.program.pause();
    }
    pub fn toggle_play(&self) {
        self.focus(false);
        self.program.toggle_play();
    }
    pub fn seek(&self, t: Time) {
        self.program.seek(t);
    }
    pub fn step(&self, frames: i64) {
        self.program.step(frames);
    }
    pub fn shuttle(&self, key: ShuttleKey, pressed: bool) {
        if pressed {
            self.focus(false);
        }
        self.program.shuttle(key, pressed);
    }
    pub fn scrub(&self, t: Time) {
        self.program.scrub(t);
    }
    pub fn end_scrub(&self) {
        self.program.end_scrub();
    }
    pub fn set_loop(&self, on: bool) {
        self.program.set_loop(on);
    }
    pub fn play_around(&self) {
        self.focus(false);
        self.program.play_around();
    }
    pub fn playhead(&self) -> Time {
        self.program.playhead()
    }
    pub fn mode(&self) -> Mode {
        self.program.mode()
    }
    pub fn is_playing(&self) -> bool {
        self.program.is_playing()
    }
    /// The program frame on screen.
    pub fn latest(&self) -> Option<Presented<O>> {
        self.program.latest()
    }
    pub fn stats(&self) -> Stats {
        self.program.stats()
    }
}

impl Runtime<CpuFrame> {
    /// A runtime drawing with the CPU fallback compositor (headless tests, no usable GPU).
    pub fn with_cpu_compositor(cfg: RuntimeConfig) -> Runtime<CpuFrame> {
        let rt = Runtime::new(cfg);
        rt.slot.set(Some(Box::new(CpuCompositor::new())));
        rt
    }
}

#[cfg(feature = "gpu")]
impl Runtime<GpuFrame> {
    /// A runtime drawing with razor-render on `gpu` (share the UI's device). Returns the
    /// compositor's live counters too.
    pub fn with_gpu(cfg: RuntimeConfig, gpu: &Gpu) -> Runtime<GpuFrame> {
        let rt = Runtime::new(cfg);
        let c = GpuCompositor::new(gpu);
        *rt.gpu_stats.lock() = Some(c.stats());
        rt.slot.set(Some(Box::new(c)));
        rt
    }

    /// Open the GPU (`razor_gpu::open(None)`: Vulkan first on this PC) and draw with it.
    pub fn with_gpu_compositor(cfg: RuntimeConfig) -> anyhow::Result<(Runtime<GpuFrame>, Gpu)> {
        let gpu = razor_gpu::open(None)?;
        Ok((Runtime::with_gpu(cfg, &gpu), gpu))
    }

    /// The GPU compositor's counters (uploads, draw and wait times).
    pub fn gpu_stats(&self) -> Option<GpuStats> {
        self.gpu_stats.lock().as_ref().map(|s| s.lock().clone())
    }
}
