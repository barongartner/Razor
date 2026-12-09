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
