//! Razor's project model. Everything that edits or reads a project goes through these types:
//! the UI, the Ask AI tools, the renderer, the audio engine and export.
//!
//! Rules every crate follows:
//! - Time is `Time` (flicks, 705,600,000 per second). Never f64 seconds inside the model.
//! - A project is edited only through `Project` methods (see `ops`), inside a `History`
//!   transaction, so every change undoes.
//! - Effects, transitions and generators are identified by string ids registered in `registry`.
//!   The UI, the AI and the renderer all read the same descriptors.
//! - The renderer never walks tracks itself: it asks `graph::resolve_frame` what to draw.
//! - Every op leaves a project that passes `Project::validate`.
//!
//! Modules:
//! - `time`, `value`, `ids`: flicks, parameters and keyframes, typed ids
//! - `media`, `sequence`, `project`: the model (bin, timelines, items, captions, multicam)
//! - `ops`: every edit (see `ops/mod.rs` for the file list)
//! - `history`: undo and redo by snapshot
//! - `validate`: project invariants
//! - `versions`: the last N autosaves of a project in a folder
//! - `template`: motion graphics templates (format, layout, field values); ops in `ops/templates.rs`
//! - `atomic`: crash-safe file replace (temp, flush, rename with retries, one `.bak`)
//! - `migrate`: project format versions and the migrations between them
//! - `load`: robust open (salvage broken JSON, keep unknown fields, repair, report)
//! - `journal`: crash recovery, an append-only log of committed edits since the last save
//! - `registry`: effect, transition and generator descriptors
//! - `graph`: what to draw and play at a given time
//! - `color_mgmt`: working space, and how HDR clips are tone mapped per sequence and per clip

pub mod color_mgmt;
pub mod atomic;
pub mod graph;
pub mod helper;
pub mod history;
pub mod ids;
pub mod journal;
pub mod load;
pub mod matte;
pub mod media;
pub mod migrate;
pub mod ops;
pub mod project;
pub mod registry;
pub mod sequence;
pub mod template;
pub mod time;
pub mod validate;
pub mod value;
pub mod versions;

#[cfg(test)]
pub(crate) mod testutil;

pub use color_mgmt::*;
pub use graph::*;
pub use history::History;
pub use ids::*;
pub use matte::*;
pub use media::*;
pub use project::*;
pub use sequence::*;
pub use time::*;
pub use value::*;
pub use versions::{VersionInfo, VersionStore};
pub use atomic::{SaveOptions, SaveOutcome};
pub use journal::{Journal, Recovered};
pub use load::{LoadError, LoadOptions, LoadReport, UnknownPolicy};
pub use ops::RepairReport;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum EditError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("track is locked")]
    Locked,
    #[error("invalid edit: {0}")]
    Invalid(String),
}

pub type EditResult<T> = Result<T, EditError>;
