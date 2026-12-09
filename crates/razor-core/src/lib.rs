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

pub mod graph;
pub mod history;
pub mod ids;
pub mod media;
pub mod ops;
pub mod project;
pub mod registry;
pub mod sequence;
pub mod time;
pub mod validate;
pub mod value;
pub mod versions;

#[cfg(test)]
pub(crate) mod testutil;

pub use graph::*;
pub use history::History;
pub use ids::*;
pub use media::*;
pub use project::*;
pub use sequence::*;
pub use time::*;
pub use value::*;
pub use versions::{VersionInfo, VersionStore};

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
