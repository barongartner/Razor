//! Heavy AI audio, rendered on the render helper: Premiere's Enhance Speech, Final Cut's Voice
//! Isolation, Resolve's dialogue separation, and Essential Sound style role tagging.
//!
//! - **Enhance Speech** (`razor.audio.enhance_speech`): DeepFilterNet 3 (the `deep-filter`
//!   0.5.6 Rust CLI) removes noise from the source; the engine blends it with the original by
//!   `strength`.
//! - **Isolate Voice** (`razor.audio.isolate_voice`): splits the source into dialogue, music
//!   and other stems that sum back to the original. `fast` uses MRX (MERL's dialogue / music /
//!   effects model); `best` takes the dialogue from HTDemucs' vocal stem and the music from MRX.
//!   The engine mixes the stems with the `voice` and `background` levels.
//! - **Audio tagging**: PANNs CNN14 (AudioSet, 527 classes) on the helper, folded into
//!   dialogue / music / SFX / ambience per 2 s window, with a plain Rust heuristic
//!   (`heuristic`) when the helper is offline. The clip's role goes into
//!   `MediaItem::audio_role`, and `SmartRule::AudioRole` bins by it.
//!
//! How it fits together:
//! - `plan::plan` finds every block of cached audio a project needs; `jobs::JobSpec` turns the
//!   missing ones into jobs and `jobs::Jobs` runs them (submit, progress, cancel, result).
//! - `cache` names the files (media id + stream + source range + params hash) and reads them.
//! - `substitute` is the contract with the audio engine: how it swaps cached audio in for the
//!   decoded source and mixes it live.
//! - The helper side is `helper/enhance/razor_enhance.py` and `install.sh`, compiled into this
//!   crate and uploaded to the helper when they change.
//!
//! For the other crates:
//! - **razor-audio / razor-engine**: follow `substitute` (source stage, mix rules, pending
//!   fallback). One `Substitute` per decode thread; call `apply` per engine block.
//! - **razor-app**: when an AI effect is added or its `quality` changes, submit
//!   `JobSpec::render_missing(&project, cache_dir)` to a `Jobs` and show `progress`; finished
//!   blocks are picked up by the engine within a second. On import, submit
//!   `JobSpec::tag_many(..., TagBackend::Auto, ...)` and apply the roles with
//!   `Project::set_audio_roles` inside one `History` transaction. A smart bin with
//!   `SmartRule::AudioRole { role }` matches `media.audio_role == Some(role)`.
//! - **razor-export on the helper**: the cached AI audio lives on this PC. `plan::plan` lists
//!   every block a project uses (`Need::key.path(cache_dir, block, stem)`); ship those files
//!   with the job, or render them first.
//!
//! Measured on the helper (i5-3550, 4 GB), Windows SAPI speech mixed with generated noise and
//! music at known levels, through the whole path (ffmpeg cut here, model there, cache, engine
//! substitution), see `tests/helper_e2e.rs`:
//! - Enhance Speech, 60 s per case, room noise (pink + 60 Hz hum + fan) at 0 / 5 / 10 dB SNR:
//!   SI-SDR 0.0 -> 8.1, 5.1 -> 11.5 (from an MP4 with AAC audio), 10.0 -> 14.6 dB. 0.30 to 0.33
//!   of real time; about 110 MB. Output lag 0 samples.
//! - Isolate Voice, speech + music at 0 dB + room noise at 10 dB, 60 s: dialogue SI-SDR -0.5 ->
//!   9.1 dB (fast, MRX, 0.34 of real time, 1.3 GB peak) or 10.3 dB (best, 2.9x real time,
//!   1.6 GB peak); music stem -0.3 -> 10.1 dB; background (music + other) 0.5 -> 9.6 / 10.5 dB;
//!   stems sum back to the mix to 151 dB (float rounding). The `other` stem is a residual, not
//!   a clean effects stem (-4 to -6 dB against the noise alone). Lag 0 samples.
//! - Tagging, 20 generated clips (6 dialogue, 4 music, 5 SFX, 5 ambience) plus 2 real songs:
//!   CNN14 alone 18 of 22 clips, 87% of non-silent windows (it misses sparse synthetic effects
//!   and calls a steady rumble "Vehicle"); CNN14 with the heuristic fallback 22 of 22, 100% of
//!   windows (the heuristic's thresholds were set on these same synthetic clips, so read that
//!   as an upper bound); heuristic alone 20 of 22, 60% of windows (it called a real song
//!   ambience). CNN14 costs 6.4 s per minute of audio on the helper in one batched run, the
//!   heuristic 0.22 s per minute on this PC.

pub mod cache;
pub mod extract;
pub mod helper;
pub mod heuristic;
pub mod jobs;
pub mod metrics;
pub mod plan;
pub mod substitute;
pub mod tags;
pub mod testsig;
pub mod wav;

pub use cache::{AiKind, CacheKey, CacheReader, Recipe, Stem};
pub use jobs::{EnhanceConfig, JobId, JobKind, JobOutput, JobProgress, JobSpec, JobState, Jobs, RunStats, TagBackend, TagItem, TagResult};
pub use plan::{Need, plan};
pub use substitute::{Status, Substitute, mix_enhance, mix_isolate, source_stage};
pub use tags::{ClipTags, RoleScores, WindowTag};
pub use wav::Audio;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("wav: {0}")]
    Wav(#[from] hound::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("render helper: {0}")]
    Helper(String),
    #[error("ffmpeg: {0}")]
    Ffmpeg(String),
    #[error("cancelled")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, Error>;
