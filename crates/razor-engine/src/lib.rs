//! Playback engine: clock, decode prefetch, composited-frame cache, render scheduling, scrubbing,
//! J/K/L shuttle, loop and play-around, source monitor playback, render previews and stats.
//!
//! The engine never decodes, draws or plays sound itself. It drives four narrow traits, defined
//! right here, which razor-app implements with adapters over the real crates:
//!
//! | Trait | Implemented by | What the engine needs from it |
//! |---|---|---|
//! | [`DecodeService`] | razor-media | "decode this file at this source time, accurate or fast", answered on a channel, cancellable |
//! | [`Compositor`] | razor-render | `FrameGraph` + decoded frames -> one output frame (GPU texture handle) |
//! | [`AudioOut`] | razor-audio | play the program from a time at a speed, stop, report the audible position (the master clock) |
//! | [`PreviewEncoderFactory`] | razor-export | write rendered frames to a render-preview file |
//!
//! Threads (see [`Engine`]):
//! - The UI thread only sends commands and reads the latest presented frame. Nothing it calls
//!   blocks on decode, render or audio.
//! - One engine thread per monitor runs the transport, clock, lookahead, cache and presenter.
//! - Exactly one GPU render thread ([`RenderThread`]) owns the `Compositor`. Program and source
//!   monitor engines share it.
//! - The decode worker pool belongs to the `DecodeService`; the engine only submits and cancels.
//!
//! Time follows sound: while audio plays, [`AudioOut::position`] is the clock and video frames
//! are presented on sequence-rate boundaries of that clock. A frame that isn't ready on time is
//! dropped (the previous one stays up); the clock never waits for video.
//!
//! Wiring in the app (the adapter types are razor-app's newtypes over the real crates):
//!
//! ```ignore
//! let render = RenderThread::spawn(CompositorAdapter::new(&gpu)?);   // impl Compositor
//! let program: Engine<MediaDecoder, GpuFrame> =
//!     Engine::new(cfg.clone(), decoder.clone(), render.handle(), Some(program_audio), Some(encoders));
//! let source: Engine<MediaDecoder, GpuFrame> =
//!     Engine::new(cfg, decoder, render.handle(), Some(source_audio), None);
//! program.set_project(project_arc);   // after every History commit, undo and redo
//! program.set_sequence(seq);
//! // each UI frame: if let Some((frame, t)) = program.latest_frame() { draw frame }
//! ```
//!
//! `GpuFrame` must be a type razor-app owns (e.g. `struct GpuFrame(Arc<razor_gpu::Frame>)`) so
//! it can implement [`FrameHandle`].

use crossbeam_channel::Sender;
use razor_core::{FrameGraph, MediaId, Project, Rate, SequenceId, Time};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

mod cache;
mod clock;
mod sched;
mod engine;
mod fingerprint;
pub mod mock;
mod previews;
mod render;
mod stats;
mod transport;
#[cfg(test)]
mod tests;

pub use clock::{ClockSource, PlaybackClock, SystemTime};
pub use engine::{Engine, EngineConfig, Presented};
pub use fingerprint::{FileChoice, MediaNeed, choose_file, media_needs};
pub use previews::PreviewSegment;
pub use render::{RenderDone, RenderHandle, RenderJob, RenderQueue, RenderRequest, RenderThread, run_job};
pub use stats::Stats;
pub use transport::{Mode, ShuttleKey, Transport};

// ---------------------------------------------------------------------------------------------
// Decode
// ---------------------------------------------------------------------------------------------

/// Engine-assigned id of one decode request. Unique for the life of the process.
pub type RequestId = u64;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum DecodeMode {
    /// The exact frame that contains `time`. Playback, paused frames, render previews.
    Accurate,
    /// Whatever is cheapest near `time`: a frame already decoded nearby, or the keyframe at or
    /// before it. Used while scrubbing and for 4x / 8x shuttle. Set `DecodedFrame::exact` when
    /// the frame you return happens to contain `time` anyway.
    Fast,
}

/// Lower sorts first. Decoders should serve `Now` before `Soon` before `Background`, FIFO
/// within a level.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    /// The frame on screen next (paused frame, scrub target, release of a scrub).
    Now,
    /// Playback lookahead.
    Soon,
    /// Prefetch around a paused frame, render previews.
    Background,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecodeRequest {
    pub id: RequestId,
    /// The bin item this frame belongs to. None for render-preview files.
    pub media: Option<MediaId>,
    /// File to read: the original, its proxy, or a render-preview file. The same `Arc` is
    /// reused for every request on that file, so a decoder can key its per-file state on it.
    pub path: Arc<str>,
    /// Source time of the wanted frame, in the file's own timeline (stills always ask for 0).
    pub time: Time,
    pub mode: DecodeMode,
    pub priority: Priority,
}

#[derive(Clone, Debug)]
pub struct DecodedFrame<F> {
    pub frame: F,
    /// Source time of the frame actually returned.
    pub pts: Time,
    /// True when this frame contains the requested time (always true for `Accurate`).
    pub exact: bool,
}

#[derive(Clone, Debug)]
pub struct DecodeResult<F> {
    pub id: RequestId,
    pub result: Result<DecodedFrame<F>, String>,
}

/// The decode worker pool (razor-media). Called from the engine thread; neither method may block
/// for longer than a queue push.
pub trait DecodeService: Send + Sync + 'static {
    /// A decoded picture: a CPU YUV buffer or an uploaded GPU texture, whatever the compositor
    /// takes. Cloned once per layer that uses it, so make it a cheap handle (`Arc`).
    type Frame: Clone + Send + Sync + 'static;
    /// Queue a decode. Exactly one `DecodeResult` with `req.id` goes to `reply`, unless the
    /// request is cancelled first (then a result may still arrive and is ignored).
    fn submit(&self, req: DecodeRequest, reply: &Sender<DecodeResult<Self::Frame>>);
    /// Drop queued requests. Work already running may finish; that's fine.
    fn cancel(&self, ids: &[RequestId]);
}

// ---------------------------------------------------------------------------------------------
// Compositor
// ---------------------------------------------------------------------------------------------

/// What the engine got back for one media frame a layer needs.
#[derive(Clone, Debug)]
pub enum LayerFrame<F> {
    Ready(DecodedFrame<F>),
    /// No file to read: the original is missing and there's no finished proxy.
    Offline,
    /// The decoder gave up (corrupt file, past the end).
    Failed(String),
}

impl<F> LayerFrame<F> {
    pub fn ready(&self) -> Option<&DecodedFrame<F>> {
        match self {
            LayerFrame::Ready(d) => Some(d),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct FrameEntry<F> {
    pub media: MediaId,
    /// Exactly the `time` of the `LayerSource::Media` in the graph.
    pub time: Time,
    pub frame: LayerFrame<F>,
    /// The following source frame, for layers with `FrameBlend::Blend`.
    pub next: Option<LayerFrame<F>>,
}

/// The decoded frames for every `LayerSource::Media` in one `FrameGraph`, nested graphs and
/// both sides of transitions included.
#[derive(Clone, Debug)]
pub struct FrameSet<F> {
    pub entries: Vec<FrameEntry<F>>,
}

impl<F> FrameSet<F> {
    pub fn entry(&self, media: MediaId, time: Time) -> Option<&FrameEntry<F>> {
        self.entries.iter().find(|e| e.media == media && e.time == time)
    }
    /// The decoded frame for a `LayerSource::Media { media, time, .. }`, if it decoded.
    pub fn get(&self, media: MediaId, time: Time) -> Option<&DecodedFrame<F>> {
        self.entry(media, time).and_then(|e| e.frame.ready())
    }
}

/// A presented frame as the UI holds it. Cheap to clone (an `Arc` around a GPU texture).
pub trait FrameHandle: Clone + Send + Sync + 'static {
    /// Memory the frame pins (GPU bytes), for the cache budget.
    fn byte_size(&self) -> usize;
}

/// razor-render's compositor. Lives on the render thread; created once.
pub trait Compositor: Send + 'static {
    /// The decoder's frame type.
    type Input: Clone + Send + Sync + 'static;
    type Output: FrameHandle;
    /// Draw one sequence frame at `scale` (output is `graph.width * scale` by
    /// `graph.height * scale`, rounded). Layers whose entry is missing, offline or failed draw
    /// the offline slate or nothing; never fail the whole frame for one layer.
    fn render(&mut self, graph: &FrameGraph, frames: &FrameSet<Self::Input>, scale: f32) -> anyhow::Result<Self::Output>;
    /// Draw one decoded frame upright (apply its rotation) and fitted into `width` x `height`.
    /// The source monitor and render-preview playback use this. `None` draws the offline slate.
    fn render_single(&mut self, frame: Option<&DecodedFrame<Self::Input>>, width: u32, height: u32) -> anyhow::Result<Self::Output>;
}

// ---------------------------------------------------------------------------------------------
// Audio
// ---------------------------------------------------------------------------------------------

/// What an `AudioOut` should play.
#[derive(Clone)]
pub enum AudioProgram {
    Silence,
    /// The sequence mix (`razor_core::resolve_audio`).
    Sequence { project: Arc<Project>, sequence: SequenceId },
    /// One media file's audio (source monitor).
    Source { project: Arc<Project>, media: MediaId },
}

/// razor-audio's output (cpal stream plus mixer). Called from the engine thread; no method may
/// block.
pub trait AudioOut: Send + Sync {
    /// Called on every project revision and target change. Keep playing without a glitch when
    /// the content under the playhead didn't change.
    fn set_program(&self, program: AudioProgram);
    /// Start (or restart) output at timeline time `from`, at `speed` (1.0 normal, 2.0 double,
    /// negative plays backwards). Return false when you can't play at that speed; the engine
    /// then runs video on the wall clock and expects silence.
    fn play(&self, from: Time, speed: f64) -> bool;
    fn stop(&self);
    /// Timeline time of the sample reaching the speakers right now, extrapolated between
    /// callbacks so it moves smoothly. `None` until the first sample of the current `play` is
    /// audible, and while stopped. This is the master clock.
    fn position(&self) -> Option<Time>;
    /// A short audio snippet at `at` while the user drags the playhead. Optional.
    fn scrub(&self, _at: Time) {}
}

// ---------------------------------------------------------------------------------------------
// Render previews
// ---------------------------------------------------------------------------------------------

/// Writes one render-preview file: frames arrive in order, one per sequence frame, starting at
/// file time 0, all the same size. The file must decode back frame-exact at those times.
pub trait PreviewEncoder<O>: Send {
    /// Called on the engine thread; queue the work (GPU readback, encode) instead of doing it
    /// inline.
    fn push(&mut self, frame: &O) -> anyhow::Result<()>;
    /// Flush and close the file. Runs on its own short-lived thread, so it may block.
    fn finish(self: Box<Self>) -> anyhow::Result<()>;
}

/// razor-export's encoder for render previews (an intra-only or short-GOP codec that decodes
/// fast on this PC).
pub trait PreviewEncoderFactory<O>: Send + Sync {
    fn create(&self, path: &Path, width: u32, height: u32, rate: Rate) -> anyhow::Result<Box<dyn PreviewEncoder<O>>>;
    /// File extension without the dot.
    fn extension(&self) -> &'static str {
        "mkv"
    }
}

// ---------------------------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------------------------

/// Monotonic time since an arbitrary origin. `SystemTime` in the app, `mock::ManualTime` in tests.
pub trait TimeSource: Send + Sync {
    fn now(&self) -> Duration;
}

/// What a monitor shows.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    /// The program monitor: a sequence through the compositor.
    Sequence(SequenceId),
    /// The source monitor: one media file, drawn with `Compositor::render_single`.
    Source(MediaId),
}
