//! Smart editing for Razor: the algorithms behind Remix, cut to the beat, silence and filler
//! cutting, multicam SmartSwitch, cleanup, the highlights picker, auto chapters, B-roll
//! placement, J and L cuts, pacing, shot matching and the reel hook finder. The UI and the Ask AI
//! tools call these.
//!
//! Every function here is pure and deterministic: plain inputs in (beat times, silence ranges,
//! transcript words, loudness curves, razor-core sequences), a plan out. Nothing touches a
//! project or a file. Each result converts to a `razor_core::ops::smart::SmartPlan`, which the
//! caller applies with `Project::apply_smart_plan` inside one `History` transaction, so a whole
//! smart edit is one undo step.
//!
//! | Module | What |
//! |---|---|
//! | `remix` | Retime a song to a target length on bar boundaries with crossfades. |
//! | `beat_cut` | Snap cuts to beats; energy-aware beat montages. |
//! | `silence` | Silence and filler word removal with padding, never mid-word. |
//! | `multicam` | Pick angles from who's talking: min shot length, reactions, wide shots. |
//! | `cleanup` | Remove gaps, split at scene cuts, trim shots to their speech. |
//! | `highlights` | Score moments and pick the best for a reel of a set length. |
//! | `chapters` | Topic segmentation of a transcript into named chapter markers. |
//! | `broll` | Cutaways on V2 when keywords are said, from search hits or picked ranges. |
//! | `jl_cuts` | J and L cuts where speech crosses a dialogue cut, as sound-only roll edits. |
//! | `pacing` | Shots per minute, section averages, long and static shots; tighten to a pace. |
//! | `shot_match` | Group shots by camera and look, Match Color each group to a hero shot. |
//! | `hook` | Find the strongest 1 to 3 s moment and open the reel on it. |
//! | `text` | Word normalizing, stemming and stopwords shared by the transcript tools. |
//!
//! Auto ducking is razor-audio's; it isn't repeated here.
//!
//! Analysis results (razor-analysis) reach these functions as plain values: `Envelope` for
//! any sampled curve (loudness in dB, crowd energy, motion, novelty), `BeatGrid` for beats,
//! `TimeRange` lists for silences, `razor_core::Word` for the transcript, `Time` lists for
//! scene cuts.

pub mod beat_cut;
pub mod broll;
pub mod chapters;
pub mod cleanup;
pub mod grid;
pub mod highlights;
pub mod hook;
pub mod jl_cuts;
pub mod multicam;
pub mod pacing;
pub mod ranges;
pub mod remix;
pub mod shot_match;
pub mod signal;
pub mod silence;
pub mod text;

#[cfg(test)]
mod integration;
#[cfg(test)]
mod testutil;

pub use broll::{BrollCandidate, BrollCue, BrollMiss, BrollOptions, BrollPlan, BrollShot, occupied, plan_broll};
pub use chapters::{Chapter, ChapterOptions, ChapterPlan, auto_chapters};
pub use beat_cut::{Cut, CutSnap, MontageClip, MontageOptions, MontagePlan, SnapOptions, assemble_montage, snap_cuts, snap_track, track_cuts};
pub use cleanup::{GapOptions, SpeechTrimOptions, find_gaps, remove_gaps_plan, scene_split_plan, scene_splits, speech_trims, trim_to_speech_plan};
pub use grid::BeatGrid;
pub use highlights::{Highlight, HighlightOptions, HighlightOrder, HighlightPlan, HighlightSource, pick_highlights};
pub use hook::{Hook, HookOptions, HookPlan, HookSignals, HookWeights, find_hook};
pub use jl_cuts::{JlKind, JlOptions, JlPlan, JlReason, JlSuggestion, suggest_jl};
pub use multicam::{AngleRole, AngleTrack, SwitchOptions, SwitchPlan, SwitchReason, SwitchShot, smart_switch};
pub use pacing::{PaceSection, PaceShot, PacePoint, PacingOptions, PacingReport, ShotTrim, TightenOptions, TightenPlan, TrimEnd, analyze_pacing, tighten};
pub use remix::{Music, RemixMethod, RemixOptions, RemixPlan, remix};
pub use shot_match::{LookGroup, LookStats, MATCH_EFFECT, MatchOptions, MatchPlan, ShotLook, group_looks, look_distance, plan_shot_match};
pub use signal::{Envelope, Norm};
pub use silence::{CutOptions, CutPlan, CutReason, CutSummary, Removal, plan_cuts};

pub use razor_core::ops::smart::{AngleSwitch, AssemblyClip, CutMove, ItemTrim, Segment, SmartEdit, SmartPlan, SmartReport};
