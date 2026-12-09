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
//!
//! How the app drives it:
//!
//! ```ignore
//! // Once per open project (the cache folder can be shared by every project).
//! let queue = JobQueue::open(&project.settings.cache_dir, Some(HelperConfig::detect()))?;
//! let events = queue.events();
//! // On import, for each new MediaItem:
//! queue.submit_import(&item);
//! // When an item gets Stabilize, or a speed under 1 with FrameBlend::OpticalFlow:
//! queue.submit(&item, JobKind::Stabilize);
//! queue.submit_flow(&item, &timeline_item, sequence.settings.rate);
//! // Every UI frame (never blocks):
//! if events.try_iter().count() > 0 {
//!     queue.sync_project(&mut project);
//! }
//! // After load, undo and redo (analysis is a cache, not an edit, so undo must not lose it):
//! queue.sync_project(&mut project);
//! ```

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
pub use helper::HelperConfig;
pub use jobs::{Job, JobEvent, JobId, JobKind, JobQueue, JobState, MediaRef, flow_request};
pub use search::{Hit, TranscriptIndex};
pub use sync::{SyncResult, sync_files};
