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
//! - `audio.rs`: volume keyframes from auto-duck, master volume, track mix, bus effects
//! - more files land here per feature (nest, multicam, captions, text edit) and are listed in
//!   `lib.rs` docs as they arrive

mod audio;
mod effects;
mod timeline;

pub use audio::Bus;
pub use timeline::*;
