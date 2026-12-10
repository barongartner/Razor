//! Edit operations. Each is a `Project` method that changes the project and returns the ids it
//! made, or an `EditError`. Callers wrap edits in a `History` transaction, which rolls back on
//! error, so a failed op never leaves a half-done edit behind.
//!
//! The same methods back the UI, keyboard shortcuts and the Ask AI tools, so every edit Claude
//! can make is one a person can make, and the other way round. Every op leaves a project that
//! passes `Project::validate` (see `validate.rs` and the randomized test in `tests/`).
//!
//! Files:
//! - `timeline.rs`: split, overwrite, insert, remove, ripple, move, trim, roll, slip, slide,
//!   rate stretch, speed, freeze frame, gaps, add clip
//! - `effects.rs`: effects, params, keyframes, transitions, markers, tracks, links
//! - `captions.rs`: caption tracks and cues, readable cues from transcript words
//! - `speed.rs`: speed ramps, reverse, time remap keys, source-to-timeline mapping
//! - `textedit.rs`: cut by deleting transcript words, remove silences and filler words
//! - `sync.rs`: sync a camera clip with separately recorded sound, merge, replace audio
//! - `edit3pt.rs`: three- and four-point edits, insert, overwrite, replace, fit to fill,
//!   append, lift, extract, match frame
//! - `nest.rs`: nest clips into a sequence (compound clips) and break them apart
//! - `items.rs`: titles, shapes, generators, mattes, adjustment layers, copy/paste/duplicate,
//!   enable, rename, label, groups, clip markers, title styles
//! - `multicam.rs`: multicam clips, live angle switching, flatten
//! - `scenes.rs`: split clips at scene cuts
//! - `media.rs`: import, bins, smart bins, search, relink, ratings, labels, notes, media
//!   markers, subclips
//! - `holds.rs`: Add Frame Hold and Insert Frame Hold Segment (Premiere's frame holds)
//! - `bin_extras.rs`: new sequences, adjustment layers kept in the bin, sequences dropped as
//!   nested clips
//! - `sequences.rs`: canvas presets, settings, duplicate, remove, active sequence, marks
//! - `common.rs`: shared helpers (not public)
//! - `params.rs`: whole-parameter edits (inspector drags and the keyframe editor make one undo
//!   step per gesture) for item effects, transitions and generator items
//! - `voiceover.rs`: place a voice clip (Speech Generator output or a recording) on a free audio
//!   track with its words as the transcript, plus optional captions
//! - `extras.rs`: pruning and copying the data the files below keep beside the timeline
//! - `auditions.rs`: Final Cut auditions, alternate takes switched in place, finalize
//! - `keywords.rs`: keywords on media and source ranges, keyword collections (and the
//!   `SmartRule::Keyword` smart bins), favorite and reject ranges
//! - `presets.rs`: effect presets saved from an item and applied to others
//! - `folders.rs`: track folders (nest, collapse, switches pass down) and track groups (shared
//!   mute, solo and lock)
//! - `roles.rs`: audio roles and subroles on tracks and items, and the stem plan export reads
//! - `compare.rs`: compare two sequences (structured diff) and merge chosen changes
//! - `index.rs`: the sequence index, one filtered query over items, markers, captions and
//!   keywords with timeline times
//! - `smart.rs`: smart edit plans (remix, beat cuts, silence and filler cuts, multicam
//!   switching, cleanup, highlights) built by razor-smart, and the ops that apply them. Its
//!   types live at `razor_core::ops::smart` (not glob re-exported, to keep names apart).
//! - `smart_mark.rs`: plan steps that add sequence markers (auto chapters) and clip effects
//!   with preset values (shot matching); types re-exported from `smart`
//! - `segment.rs`: AI masks (person and object mattes from `razor-segment`) on effect masks
//! - `reframe.rs`: Auto Reframe keys on a clip's transform, copy a sequence onto a new canvas
//! - `audio.rs`: volume keyframes from auto-duck, master volume, track mix, bus effects
//! - `repair.rs`: fix a damaged project so it passes `validate` again, saying what changed
//! - `ingest.rs`: files copied off a phone, camera or card (razor-import) into date bins with
//!   an "Original" marker holding the device path; says which need proxies and transcripts
//! - `manage.rs`: unused media, merge duplicates, drop proxies and analysis, walk every file path
//!   (razor-manage does the file side: collect, consolidate, archive, clean caches)
//! - `merge.rs`: bring a whole project (a Premiere import) into this one under one bin
//! - `ai_audio.rs`: audio roles from tagging (owned by razor-enhance)
//! - `templates.rs`: motion graphics templates: add an instance, edit its fields, lay instances
//!   out again for a new canvas
//! - `source_marks.rs`: source monitor in and out marks per media file
//! - `grade.rs`: Auto Color and Match Color write their solved values into a clip's color
//!   effects (find or add, set static values, remove a kind)
//! - `hdr.rs`: per-clip HDR mode and the sequence's tone mapping settings (`color_mgmt`)
//! - `channels.rs`: Audio Channels (stereo, left, right, mono, swap as the clip's
//!   `razor.audio.channels` effect) and dual mono (a linked right channel copy)
//! - `clip_gain.rs`: clip gain (`razor.audio.gain` ahead of volume), what Audio > Normalize sets
//! - `project_settings.rs`: Edit > Preferences' project settings (cache, proxies, new
//!   sequence defaults, still duration) as one undo step
//! - `frame_size.rs`: Scale to Frame Size (the transform's fit switch) and Set to Frame Size
//!   (native size with Scale set to fit)
//! - `cut.rs`: the Cut page's quick edits: smart insert at the nearest cut, ripple overwrite,
//!   place on top, close up (punch-in copy on the track above), swap two clips

pub(crate) mod common;
mod auditions;
mod bin_extras;
mod holds;
mod compare;
mod extras;
mod channels;
mod clip_gain;
mod first_clip;
mod folders;
mod frame_size;
mod index;
mod keywords;
mod presets;
mod project_settings;
mod roles;
mod captions;
mod cut;
mod edit3pt;
mod audio;
mod ai_audio;
mod effects;
mod items;
mod manage;
mod merge;
mod media;
mod multicam;
mod nest;
mod params;
mod scenes;
mod sequences;
mod source_marks;
mod speed;
mod sync;
mod textedit;
pub mod smart;
mod smart_mark;
mod segment;
mod reframe;
mod ingest;
mod templates;
mod hdr;
mod grade;
mod repair;
mod ripple;
mod timeline;
mod voiceover;

pub use auditions::*;
pub use bin_extras::*;
pub use holds::*;
pub use captions::*;
pub use channels::*;
pub use clip_gain::*;
pub use compare::*;
pub use cut::*;
pub use edit3pt::*;
pub use folders::*;
pub use index::*;
pub use ingest::*;
pub use repair::*;
pub use items::*;
pub use manage::*;
pub use keywords::*;
pub use presets::*;
pub use roles::*;
pub use merge::*;
pub use media::*;
pub use nest::*;
pub use sequences::*;
pub use speed::*;
pub use templates::*;
pub use textedit::*;
pub use audio::Bus;
pub use timeline::*;
pub use grade::*;
pub use voiceover::*;
