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

pub mod dsp;
pub mod duck;
pub mod effects;
pub mod fades;
pub mod meters;
pub mod mixer;
pub mod offline;
pub mod output;
pub mod record;
pub mod ring;
pub mod stretch;

pub use duck::{DuckParams, DuckTarget, ItemDuck, auto_duck};
pub use fades::FadeShape;
pub use meters::{ChannelMeter, LoudnessMeter, MeterSnapshot, TrackMeter};
pub use mixer::{MAX_BLOCK, Mixer};
pub use offline::{LoudnessReport, loudness, normalize_gain_db, render_offline};
pub use output::{AudioOutput, ClockReading, OutputConfig, OutputStatus};
pub use record::{RecordOptions, Recording, Recorder, input_devices};

use razor_core::{AudioSource, Time};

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
}

/// A provider with nothing in it (every read is silence). Handy for tests and for an engine
/// with no media loaded.
pub struct SilentProvider;

impl AudioProvider for SilentProvider {
    fn read(&self, _: &AudioSource, _: Time, _: usize, _: u32, _: u16, _: &mut [f32]) -> usize {
        0
    }
}
