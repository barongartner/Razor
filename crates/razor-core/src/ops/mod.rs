//! Edit operations. Each is a `Project` method that changes the project and returns the ids it
//! made, or an `EditError` and leaves the project as it was (callers wrap edits in a `History`
//! transaction, which rolls back on error).
//!
//! The same methods back the UI, keyboard shortcuts and the Ask AI tools, so every edit Claude
//! can make is one a person can make, and the other way round.
//!
//! Files (one owner each, so parallel work never collides):
//! - `timeline.rs`: split, overwrite, insert, remove, ripple, move, trim, roll, slip, slide,
//!   rate stretch, speed, gaps, add clip
//! - `effects.rs`: effects, params, keyframes, transitions, markers, tracks
//! - `bins.rs`: bins, smart bins, clip name, label, rating and notes
//! - `params.rs`: whole-parameter edits (inspector drags, keyframe editor), master fader,
//!   saved title styles
//! - more files land here per feature (nest, multicam, captions, text edit) and are listed in
//!   `lib.rs` docs as they arrive

mod bins;
mod effects;
mod params;
mod timeline;

pub use bins::contains_ignore_case;

pub use timeline::*;
