//! Background analysis and helper jobs: transcripts, silences, scenes, beats, loudness,
//! proxies, stabilize, optical flow, audio sync, color stats, subject tracking.
//!
//! - [`jobs::JobQueue`]: the queue the app owns. Submit work per media item, read progress
//!   from `events()`, write results into the project with `sync_project`.
//! - [`formats`]: every result file's format and helpers that turn it into `razor_core`
//!   types. Other crates read analysis through these types only.
//! - Light work runs here, in Rust: [`loudness`] (EBU R128), [`silence`] (RMS gate),
//!   [`beats`] (onsets, tempo, beat grid, downbeats), [`sync`] (audio sync by envelope
//!   cross-correlation), [`color`] (Lab stats for match color), [`search`] (transcript search).
//! - Heavy work runs on the render helper over SSH ([`helper`], [`remote`]): faster-whisper
//!   transcripts, proxies ([`proxy`]), scene detection, vid.stab stabilization
//!   ([`stabilize`]), minterpolate slow motion and subject tracking.

pub mod audio;
pub mod beats;
pub mod color;
pub mod formats;
pub mod helper;
pub mod jobs;
pub mod loudness;
pub mod probe;
pub mod proxy;
pub mod remote;
pub mod search;
pub mod silence;
pub mod stabilize;
pub mod sync;

pub use formats::*;
pub use jobs::{Job, JobEvent, JobId, JobKind, JobQueue, JobState, MediaRef, flow_request};
pub use search::{Hit, TranscriptIndex};
pub use sync::{SyncResult, sync_files};
