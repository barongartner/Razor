//! Audio engine: playback, mixer, effects, meters, loudness, ducking, voiceover, time stretch.
//!
//! - [`AudioProvider`]: how the mixer gets source samples. razor-engine implements it with
//!   razor-media decoders.
//! - [`Mixer`]: renders a `razor_core::AudioGraph` (clips with speed, effects, fades; tracks
//!   with fader, pan, mute, solo, effects; master bus). Same code for playback and export.
//! - [`AudioOutput`]: the cpal stream, the mixer thread, the transport and the playback clock
//!   the engine syncs video to.
//! - [`offline`]: render a range to samples, measure loudness, normalize.
//! - [`duck`]: auto-ducking keyframes.
//! - [`record`]: voiceover recording.
//!
//! How the engine drives playback:
//!
//! ```ignore
//! let out = AudioOutput::start(provider, OutputConfig::default()); // 48 kHz stream
//! // After every committed edit (graph changes apply within the render-ahead, ~150 ms):
//! out.set_graph(razor_core::resolve_audio(&project, seq, TimeRange::new(Time::ZERO, Time::MAX)).unwrap());
//! out.play(playhead, 1.0);        // L = 2.0, 4.0, 8.0; J = -1.0, -2.0 ...; K = out.pause()
//! out.seek(t); out.scrub(t);      // seek keeps playing if it was; scrub plays 70 ms
//! let c = out.clock();            // c.time = timeline instant at the speakers: draw that frame
//! let m = out.meters();           // per-track and master levels, LUFS, for the audible block
//! ```
//!
//! Export renders with [`offline::render_stream`] on the sequence rate; normalize with
//! [`offline::loudness`] + [`offline::normalize_gain_db`] and apply the gain through
//! `Project::set_master_volume` (or a master limiter's input). Auto-duck results apply through
//! `Project::apply_volume_keys`.

pub mod dsp;
pub mod duck;
pub mod effects;
pub mod fades;
pub mod meters;
pub mod mixer;
pub mod offline;
pub mod output;
pub mod prio;
pub mod record;
pub mod ring;
pub mod stretch;

pub use duck::{DuckParams, DuckTarget, ItemDuck, auto_duck};
pub use fades::FadeShape;
pub use meters::{ChannelMeter, LoudnessMeter, MeterSnapshot, TrackMeter};
pub use mixer::{MAX_BLOCK, Mixer};
pub use offline::{LoudnessReport, loudness, loudness_of, normalize_gain_db, render_offline, render_stream};
pub use output::{AudioOutput, ClockReading, OutputConfig, OutputStatus};
pub use record::{InputLevel, RecordOptions, RecordState, Recorder, Recording, input_devices};

use razor_core::{AudioSegment, AudioSource, Time};

/// Source audio for the mixer. The engine implements this on top of razor-media's decoders.
///
/// Called from the mixer thread (and from export), never from the device callback. Playback
/// renders ahead of the speakers, so a read may take a moment, but it should not block on long
/// I/O: return what is decoded and let the rest be silence.
pub trait AudioProvider: Send + Sync {
    /// Write `frames` frames of `source` starting at source time `source_time`, resampled to
    /// `rate` and mapped to `channels` channels (mono sources duplicated to stereo), into
    /// `out` (interleaved, at least `frames * channels` long).
    ///
    /// Returns how many frames were written. The mixer zero-fills the rest, so returning fewer
    /// frames is right past the end of the media or when audio isn't decoded yet.
    ///
    /// `AudioSource::Nested` is the provider's to resolve too (render the nested sequence's
    /// `AudioGraph` with its own [`Mixer`]).
    fn read(&self, source: &AudioSource, source_time: Time, frames: usize, rate: u32, channels: u16, out: &mut [f32]) -> usize;

    /// `read` for one timeline segment (the mixer calls this for every clip). Providers that
    /// swap pre-rendered audio in for a clip's source (razor-enhance's Enhance Speech and
    /// Isolate Voice, keyed by the clip's effects) override it; the default reads the source.
    fn read_segment(&self, segment: &AudioSegment, source_time: Time, frames: usize, rate: u32, channels: u16, out: &mut [f32]) -> usize {
        self.read(&segment.source, source_time, frames, rate, channels, out)
    }
}

/// A provider with nothing in it (every read is silence). Handy for tests and for an engine
/// with no media loaded.
pub struct SilentProvider;

impl AudioProvider for SilentProvider {
    fn read(&self, _: &AudioSource, _: Time, _: usize, _: u32, _: u16, _: &mut [f32]) -> usize {
        0
    }
}
