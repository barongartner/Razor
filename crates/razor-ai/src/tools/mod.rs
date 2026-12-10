//! The tools Claude edits the timeline with. Each tool is a name, a description written for
//! Claude, a JSON schema generated from its argument struct, and a handler.
//!
//! Read tools look at an `Arc<Project>` snapshot. Edit tools prepare an operation (parsing
//! arguments and reading analysis files outside any lock), then hand it to
//! `EditorHost::apply`, which runs it on the live project inside the AI message's History
//! transaction. An operation that fails puts the project back exactly as it was, so `batch`
//! is all-or-nothing and a failed call never leaves half an edit behind.
//!
//! Conventions every tool follows (also stated in the system prompt):
//! - Times are seconds (f64) on the sequence timeline and snap to the nearest frame. Fields
//!   that start with `source_` are seconds into the media file.
//! - Ids are strings: items `c12`, media `m3`, tracks `t5` (or names `V1`, `A2`), effects
//!   `e7`, sequences `s1`, markers `k4`, transitions `x9`, caption tracks `ct6`.
//! - `sequence` is optional everywhere; the default is the active sequence (or, for tools
//!   that name an item, the sequence that holds it).

mod ai;
mod cues;
mod cutpage;
mod color;
mod edit;
mod export;
mod fx;
mod keys;
mod make;
mod media;
mod organize;
mod ramp;
mod read;
mod review;
mod smart;
mod structure;
mod text;

use crate::analysis::JsonCache;
use crate::host::{Applied, EditGate, EditorHost};
use razor_core::ops::{Edge, PlaceMode, TrimMode};
use razor_core::*;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value as J};
use std::sync::{Arc, OnceLock};

/// Shared state for tool calls: the host, the Stop gate and the analysis file cache.
pub struct Ctx {
    pub host: Arc<dyn EditorHost>,
    pub gate: EditGate,
    pub json: JsonCache,
    pub services: Arc<dyn crate::services::Services>,
}

impl Ctx {
    pub fn new(host: Arc<dyn EditorHost>, gate: EditGate) -> Ctx {
        let services = host.services();
        Ctx { host, gate, json: JsonCache::default(), services }
    }

    /// Run a prepared edit on the live project. The project is restored if `op` fails.
    fn apply(&self, label: &str, op: Op) -> Result<Applied, String> {
        let edit: crate::host::EditFn = Box::new(move |p: &mut Project| {
            let backup = p.clone();
            match op(p) {
                Ok(done) => Ok(finish(p, done)),
                Err(e) => {
                    *p = backup;
                    Err(e)
                }
            }
        });
        self.gate.run(|| self.host.apply(label, edit))?
    }
}

/// What a tool sends back to Claude.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Text(String),
    Image { mime: String, data: Vec<u8> },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reply {
    pub blocks: Vec<Block>,
}

impl Reply {
    pub fn json(v: J) -> Reply {
        Reply { blocks: vec![Block::Text(v.to_string())] }
    }
    pub fn text(s: impl Into<String>) -> Reply {
        Reply { blocks: vec![Block::Text(s.into())] }
    }
    /// All text blocks joined (tests and logs).
    pub fn text_content(&self) -> String {
        self.blocks
            .iter()
            .filter_map(|b| if let Block::Text(t) = b { Some(t.as_str()) } else { None })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Result of an edit operation, before it is turned into `Applied`.
pub struct Done {
    pub summary: String,
    pub seq: SequenceId,
    /// Items to light up on the timeline and to describe back to Claude.
    pub touched: Vec<ItemId>,
    /// Extra fields for Claude (new ids, applied deltas).
    pub data: Map<String, J>,
}

impl Done {
    fn new(seq: SequenceId, summary: impl Into<String>) -> Done {
        Done { summary: summary.into(), seq, touched: Vec::new(), data: Map::new() }
    }
    fn touch(mut self, ids: impl IntoIterator<Item = ItemId>) -> Done {
        for id in ids {
            if !self.touched.contains(&id) {
                self.touched.push(id);
            }
        }
        self
    }
    fn with(mut self, k: &str, v: J) -> Done {
        self.data.insert(k.to_string(), v);
        self
    }
}

pub type Op = Box<dyn FnOnce(&mut Project) -> Result<Done, String> + Send>;

/// Turn a finished edit into what the host and Claude get: a one-line summary, the touched
/// items, and a compact JSON result describing where those items are now.
fn finish(p: &Project, done: Done) -> Applied {
    let mut out = Map::new();
    out.insert("ok".into(), J::Bool(true));
    out.insert("did".into(), J::String(done.summary.clone()));
    for (k, v) in done.data {
        out.insert(k, v);
    }
    if let Some(s) = p.sequence(done.seq) {
        let mut items = Vec::new();
        let mut gone = Vec::new();
        for id in &done.touched {
            match s.track_of(*id).and_then(|t| s.item(*id).map(|i| (t, i))) {
                Some((t, i)) => items.push(json!({"id": i.id.to_string(), "track": t.name, "start": secs(i.start), "end": secs(i.end())})),
                None => gone.push(J::String(id.to_string())),
            }
        }
        if !items.is_empty() {
            out.insert("items".into(), J::Array(items));
        }
        if !gone.is_empty() {
            out.insert("removed".into(), J::Array(gone));
        }
        out.insert("sequence_duration".into(), json!(secs(s.duration())));
    }
    Applied { summary: done.summary, touched: done.touched, result: J::Object(out) }
}

type ReadFn = fn(&Ctx, J) -> Result<Reply, String>;
type PrepFn = fn(&Ctx, J) -> Result<Op, String>;
type MixedFn = fn(&Ctx, J) -> Result<Prepared, String>;

/// What an edit tool that can also just report (a `dry_run`) prepared.
pub enum Prepared {
    Edit(Op),
    Reply(Reply),
}

#[derive(Copy, Clone)]
enum Run {
    Read(ReadFn),
    Edit(PrepFn),
    /// An edit tool that may answer without editing (dry runs).
    Mixed(MixedFn),
}

pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    schema: fn() -> Arc<Map<String, J>>,
    run: Run,
}

impl ToolDef {
    pub fn is_edit(&self) -> bool {
        matches!(self.run, Run::Edit(_) | Run::Mixed(_))
    }
    pub fn input_schema(&self) -> Arc<Map<String, J>> {
        (self.schema)()
    }
}

macro_rules! tool {
    (read $name:literal, $args:ty, $f:path, $desc:expr) => {
        ToolDef { name: $name, description: $desc, schema: schema::<$args>, run: Run::Read($f) }
    };
    (edit $name:literal, $args:ty, $f:path, $desc:expr) => {
        ToolDef { name: $name, description: $desc, schema: schema::<$args>, run: Run::Edit($f) }
    };
    (mixed $name:literal, $args:ty, $f:path, $desc:expr) => {
        ToolDef { name: $name, description: $desc, schema: schema::<$args>, run: Run::Mixed($f) }
    };
}

/// Every tool, in the order Claude sees them.
pub static TOOLS: &[ToolDef] = &[
    // Read
    tool!(read "get_project", read::GetProject, read::get_project, "Overview of a sequence: canvas, every track with its items (ids, timeline start/end, source in/out, speed, effects that differ from defaults), transitions, markers and caption tracks. Call this first and again whenever you need fresh ids or positions."),
    tool!(read "get_item", read::GetItem, read::get_item, "Everything about one item: kind, timing, source range, speed, every effect with its id and parameter values (keyframes in timeline seconds), linked items, markers and transitions on its edges."),
    tool!(read "list_media", read::ListMedia, read::list_media, "The media bin: id, name, kind, duration, display size, frame rate, audio channels, which analyses are ready (transcript, silences, scenes, beats, loudness) and how many timeline items use it."),
    tool!(read "media_info", read::MediaInfo, read::media_info, "Full details of one media file: path, codecs, rotation, display size, audio streams, creation time, proxy, notes, markers and analysis status."),
    tool!(read "transcript", media::TranscriptArgs, media::transcript, "What is said, with timings. Default: everything audible on the sequence, mapped to timeline seconds, one line per phrase (`start-end item: text`). `words: true` gives one line per word. `media` gives the raw transcript of one file in source seconds. Use start/end to read a window."),
    tool!(read "search_transcript", media::SearchArgs, media::search_transcript, "Find words or phrases in the transcript (case and punctuation ignored, whole words). Alternatives separated by |, e.g. \"um|uh|you know\". Returns each match with timeline start/end, the item, and a few words of context."),
    tool!(read "find_silences", media::SilenceArgs, media::find_silences, "Silent stretches (dead air) on the timeline, already shrunk by `padding` so cutting them keeps a breath around speech. Also lists gaps where nothing plays at all. Uses the silence analysis, or gaps between transcript words when there is none. Pass `media` for raw source-time silences of one file."),
    tool!(read "find_scenes", media::ScenesArgs, media::find_scenes, "Shot changes detected inside the footage, mapped to timeline seconds, plus the existing edit points. Pass `media` for source-time cuts of one file."),
    tool!(read "find_beats", media::BeatsArgs, media::find_beats, "Musical beats (and downbeats, bpm) of music on the timeline in timeline seconds, for cutting on the beat. Pass `media` for source-time beats of one file."),
    tool!(read "loudness", media::LoudnessArgs, media::loudness, "Loudness of a media file: integrated LUFS, loudness range, true peak, and a short-term loudness curve (seconds, LUFS) downsampled to at most 120 points."),
    tool!(read "look", read::LookArgs, read::look, "Render frames of the sequence at timeline times and see them as images. Up to 8 times per call. width defaults to 480 px (max 768); keep it small unless you need detail. Use it to check framing, titles and what a shot shows before cutting."),
    tool!(read "review_cut", review::ReviewArgs, review::review_cut, "Watch the cut like an editor: shot list, pacing, longest holds, cuts on and off the beat, speech, what sits on top, and a contact sheet (middle frame of each shot). Use before creative notes and taste edits, and after to check."),
    tool!(read "list_effects", read::ListEffects, read::list_effects, "Effects, transitions and generators you can use, with their ids, what they do, and every parameter (type, default, range, unit, choices, whether it can be keyframed). Filter by kind or a search word."),
    // Timeline edits
    tool!(edit "add_clip", edit::AddClip, edit::add_clip, "Put bin media on the timeline: picture on a video track and sound on an audio track, linked. Overwrite (default) replaces what is under it; insert pushes later material right on every sync-locked track."),
    tool!(edit "split", edit::Split, edit::split, "Cut items in two at a timeline time (the razor tool). Default cuts every unlocked track; pass items or tracks to limit it. Returns the ids of the new right-hand pieces."),
    tool!(edit "trim", edit::Trim, edit::trim, "Move an item's head or tail. Give `to` (timeline seconds where the edge should land) or `by` (seconds, positive = later). normal: only this item changes and it stops at neighbours. ripple: later items on the track move to close or open the gap. roll: the cut with the adjacent item moves. Linked items trim with it. Limits from the source media and neighbours are applied and reported."),
    tool!(edit "ripple_delete", edit::RippleDelete, edit::ripple_delete, "Remove time and close the hole. `ranges` (or start/end) cut that time out of every unlocked track (or `tracks`), keeping everything in sync; ranges are applied last to first, so give them all in current timeline times in one call. `items` deletes those items and closes the gap on their own tracks only."),
    tool!(edit "delete", edit::Delete, edit::delete, "Delete items and leave a gap (lift). Linked items go too unless linked is false."),
    tool!(edit "move", edit::Move, edit::move_items, "Move items in time and/or to another track. `to` puts the earliest item's start there; `by` shifts by seconds. `track` names the destination of the earliest item (other items keep their offsets). Overwrite (default) replaces what is under them; insert pushes material right."),
    tool!(edit "slip", edit::Slip, edit::slip, "Show a different part of the source in the same timeline slot: `by` seconds moves the source in point (positive = later in the file). Linked items slip too."),
    tool!(edit "slide", edit::Slide, edit::slide, "Move an item between its neighbours: the previous item gets longer or shorter, the next one the opposite, total length unchanged. Linked items slide too."),
    tool!(edit "set_speed", edit::SetSpeed, edit::set_speed, "Change playback speed (1 = normal, 2 = twice as fast, 0.5 = half speed) and optionally reverse. The item's length changes to keep the same source range; ripple (default) moves later items, otherwise it is cut short at the next item. Linked audio changes too."),
    tool!(edit "speed_ramp", ramp::SpeedRamp, ramp::speed_ramp, "Speed ramp a clip: a preset aimed at moment `at` (hit: dip to slow motion; punch: fast, slow, fast; slow_out; speed_up) or exact points. 240 fps stays smooth to 12.5%, 30 fps gets choppy under 50%."),
    tool!(edit "freeze_frame", edit::Freeze, edit::freeze_frame, "Hold the frame at a timeline time for `duration` seconds, inserted at that point (later material moves right)."),
    tool!(edit "rate_stretch", edit::RateStretch, edit::rate_stretch, "Make an item last `duration` seconds by changing its speed, keeping the same source range. Linked items stretch too."),
    tool!(edit "set_canvas", edit::SetCanvas, edit::set_canvas, "Change the sequence frame size and/or frame rate. Presets: 9:16 (1080x1920), 16:9 (1920x1080), 1:1 (1080x1080), 4:5 (1080x1350). Footage keeps its transform; set razor.transform fit to fill to make wide footage cover a vertical frame."),
    tool!(edit "add_marker", edit::AddMarker, edit::add_marker, "Add a marker at a timeline time (standard, chapter, todo or beat) with optional name, note, color and duration. With item it is a clip marker that moves with the clip."),
    tool!(edit "source_edit", cutpage::SourceEdit, cutpage::source_edit, "Edit a bin clip (or a whole sequence) into the timeline with source marks: append, replace, smart_insert, ripple_overwrite or place_on_top."),
    tool!(edit "close_up", cutpage::CloseUp, cutpage::close_up, "Punch in: a scaled copy of the shot under `at` on the track above, to the end of the shot or `end`."),
    tool!(edit "swap_clips", cutpage::Swap, cutpage::swap_clips, "Swap two clips on one track (with their linked sound); what sits between them shifts."),
    // Sequences and structure
    tool!(read "list_sequences", structure::ListSequences, structure::list_sequences, "Every sequence (id, name, canvas, fps, duration, which is active, nested uses) and the bin's adjustment layers."),
    tool!(edit "sequence", structure::SequenceArgs, structure::sequence, "Sequences: new (empty, same settings as the current one), rename, switch (make active; later tools default to it) or duplicate."),
    tool!(edit "nest", structure::Nest, structure::nest, "Nest items (and their linked items) into a new sequence that sits where they were as one nested clip."),
    tool!(edit "unnest", structure::Unnest, structure::unnest, "Break a nested clip apart: its contents go back on the timeline in its place."),
    tool!(edit "add_sequence_clip", structure::AddSequenceClip, structure::add_sequence_clip, "Place a whole sequence as a nested clip in another sequence."),
    tool!(edit "add_adjustment_layer", structure::AddAdjustment, structure::add_adjustment_layer, "Add an adjustment layer (an empty video item whose effects apply to everything below it). Then add_effect on it."),
    tool!(edit "frame_hold", structure::FrameHold, structure::frame_hold, "Frame holds. add: the clip holds the frame at `at` from there to its end (sound keeps playing). insert_segment: a 2 s hold of that frame goes in at `at`."),
    tool!(edit "group", structure::Group, structure::group, "Group items so they select and move together, or ungroup them."),
    tool!(edit "edit_marker", structure::EditMarker, structure::edit_marker, "Change or delete a sequence marker (or a clip marker with item): time, name, note, kind (chapter...), color, duration."),
    // Effects and audio
    tool!(edit "add_effect", fx::AddEffect, fx::add_effect, "Add an effect from list_effects to an item. Returns the new effect id and its parameters with defaults, ready for set_param."),
    tool!(edit "remove_effect", fx::RemoveEffect, fx::remove_effect, "Remove an effect from an item by effect id (or registry id). Built-in transform, opacity, volume and pan can't be removed; set their parameters instead."),
    tool!(edit "set_param", fx::SetParam, fx::set_param, "Set an effect parameter. `effect` is an effect id (e7) or a registry id; transform, opacity, volume and pan work as short names. Volume and pan on a video item apply to its linked audio. Numbers for sliders (percent params use 0..100), true/false, \"#rrggbb\" colors, [x, y] for positions (0..1, 0.5,0.5 = center), strings for choices. On a keyframed parameter `at` (timeline seconds) edits the key there."),
    tool!(edit "set_keyframe", fx::SetKeyframe, fx::set_keyframe, "Add or replace a keyframe on a parameter at a timeline time. The first keyframe turns animation on for that parameter. interp sets how it eases into the next key (bezier takes CSS control points)."),
    tool!(edit "edit_keyframes", keys::EditKeyframes, keys::edit_keyframes, "Keyframes on any effect or transition parameter: remove one, clear all, move one in time, or set easing (one key or all)."),
    tool!(edit "add_transition", fx::AddTransition, fx::add_transition, "Put a transition on a cut, or on an item's head/tail (a fade from or to black when nothing is adjacent). Give item + edge, or track + at. Linked audio gets a matching crossfade unless audio is false. Default: cross dissolve (video) or constant power crossfade (audio), 0.5 s, centered on the cut."),
    tool!(edit "set_volume", fx::SetVolume, fx::set_volume, "Set clip volume in dB (0 = unchanged, -6 = about half as loud). Works on video items through their linked audio. Existing volume keyframes keep their shape and move by the same amount."),
    tool!(edit "fade", fx::Fade, fx::fade, "Fade items in and/or out over the given seconds: opacity for picture, volume for sound (linked items included)."),
    tool!(edit "audio_fade", keys::AudioFade, keys::audio_fade, "Audio clip fade in/out (the timeline's fade handles); 0 removes a fade. For crossfades between clips use add_transition."),
    tool!(edit "volume_keyframes", keys::VolumeKeys, keys::volume_keyframes, "Volume automation on an audio clip: keys [[seconds, dB], ...], replacing keys in that span."),
    tool!(edit "duck_music", fx::DuckMusic, fx::duck_music, "Auto duck: lower music under speech with volume keyframes. `music`: item ids or tracks (e.g. [\"A2\"]). Speech from transcripts, or the speech tracks' level (detect). attack/release ramps; pauses under min_gap stay ducked."),
    // Graphics and captions
    tool!(edit "add_title", text::AddTitle, text::add_title, "Add a text title. Placed on the lowest free video track above V1 (a new track if none is free) unless track is given. Sizes are pixels at 1080 px frame height; position is the text center in 0..1 frame coordinates."),
    tool!(edit "edit_title", text::EditTitle, text::edit_title, "Change a title's text, style, position or animation. Only the fields you pass change."),
    tool!(edit "add_shape", text::AddShape, text::add_shape, "Add a rectangle, ellipse or line with fill, stroke and corner radius. rect is [x, y, w, h] in 0..1 frame coordinates (lines go from x,y to x+w,y+h)."),
    tool!(edit "edit_shape", text::EditShape, text::edit_shape, "Change a shape: kind, rect, fill, stroke (\"none\" removes either), stroke width or corner radius."),
    tool!(edit "add_captions", text::AddCaptions, text::add_captions, "Make a caption track from the transcript of what is audible on the timeline (or of `items`), split into short cues. look: subtitle (plain line), highlight (big words, current word colored) or word_pop (one word at a time). Replaces an earlier track with the same name."),
    tool!(read "get_captions", cues::GetCaptions, cues::get_captions, "Cues of a caption track as [id, start, end, text] in timeline seconds."),
    tool!(edit "caption_track", cues::CaptionTrackArgs, cues::caption_track, "Caption tracks: new (empty, for typed captions), delete, rename, enable or disable."),
    tool!(edit "edit_cues", cues::EditCues, cues::edit_cues, "Edit caption cues in one step: add, edit (text/timing), delete, split, merge with the next, shift."),
    tool!(edit "import_captions", cues::ImportCaptions, cues::import_captions, "Import an .srt or .vtt file as a new caption track."),
    // Templates and voiceover
    tool!(read "list_templates", make::ListTemplates, make::list_templates, "Motion graphics templates (lower thirds, titles, callouts, end cards...) with their fields and defaults. id: one template in full."),
    tool!(edit "add_template", make::AddTemplate, make::add_template, "Put a template on the timeline with field values. Its layers go on video tracks above what's there."),
    tool!(edit "update_template", make::UpdateTemplate, make::update_template, "Change fields of a template already on the timeline; it lays itself out again."),
    tool!(read "list_voices", make::ListVoices, make::list_voices, "Voices for generate_voiceover: name, id, accent and gender, quality grade, sound."),
    tool!(edit "generate_voiceover", make::Voiceover, make::generate_voiceover, "Speak a script with an AI voice (render helper, up to a minute) onto a free audio track, with word timings like a transcribed recording."),
    ToolDef { name: "search_footage", description: razor_search::tool::DESCRIPTION, schema: ai::search_schema, run: Run::Read(ai::search_footage) },
    // Smart edits
    tool!(mixed "remove_silences_and_fillers", smart::RemoveSilences, smart::remove_silences, "Cut dead air and/or filler words from talking clips in one ripple delete on every track, never mid-word. Cut only what was asked: \"remove the silences\" means fillers false, \"cut the ums\" means silences false, \"tighten it up\" means both. dry_run only reports."),
    tool!(edit "remix_music", smart::RemixMusic, smart::remix_music, "Retime a song to a length by cutting whole bars with crossfades (needs beats). Replaces the clip in place."),
    tool!(edit "cut_to_beat", smart::CutToBeat, smart::cut_to_beat, "With items: re-cut those clips into a montage, one shot every n beats of the music. Without: roll the existing cuts on a track onto the nearest beats."),
    tool!(edit "highlights_reel", smart::Highlights, smart::highlights_reel, "Pick the best moments (loudness, scene changes, keywords, markers) from sources into a reel of a set length on V1/A1."),
    tool!(edit "multicam_auto_switch", smart::MulticamSwitch, smart::multicam_auto_switch, "Cut a multicam clip to whoever is talking (each angle's mic loudness), with wide shots on silence and crosstalk."),
    tool!(edit "trim_to_speech", smart::TrimToSpeech, smart::trim_to_speech, "Trim each clip's head and tail to its first and last spoken word, closing the space."),
    tool!(edit "remove_gaps", smart::RemoveGaps, smart::remove_gaps, "Close empty stretches on the timeline (ripple), keeping tracks in sync."),
    tool!(edit "split_at_scene_cuts", smart::SplitScenes, smart::split_at_scene_cuts, "Split clips at the shot changes found inside them (scene analysis)."),
    // Reframe, masks, audio finishing
    tool!(edit "reframe_sequence", ai::ReframeSequence, ai::reframe_sequence, "Auto Reframe: copy the sequence onto a new canvas with every clip's crop following its subject. The copy becomes active."),
    tool!(edit "reframe_clip", ai::ReframeClip, ai::reframe_clip, "Auto Reframe one clip: keyframe position and scale to follow its subject."),
    tool!(edit "mask_person", ai::MaskPerson, ai::mask_person, "AI mask of every person in a clip (render helper). Limits an effect to them, or cuts them out by default."),
    tool!(edit "mask_object", ai::MaskObject, ai::mask_object, "AI mask of one object picked by points or a box on one frame, tracked through the clip (render helper)."),
    tool!(edit "normalize_loudness", ai::Normalize, ai::normalize_loudness, "Measure the mix (EBU R128) and set the master gain to hit a loudness target within a true peak ceiling (a master limiter makes up what peaks hold back)."),
    tool!(edit "enhance_speech", ai::EnhanceSpeech, ai::enhance_speech, "Clean noise, hum and room tone off dialogue (AI, rendered on the helper)."),
    tool!(edit "isolate_voice", ai::IsolateVoice, ai::isolate_voice, "Split clips into voice and background with AI and rebalance them (pull a voice out of music, or remove it)."),
    tool!(mixed "auto_color", color::AutoColor, color::auto_color, "Set clips' Basic Correction from their frames: neutral whites, blacks near 0, highlights near 100 IRE, faces unclipped."),
    tool!(mixed "match_color", color::MatchColor, color::match_color, "Match clips to a reference clip or still (media id) via Basic Correction (+ Match Color). all: every other video clip."),
    tool!(edit "restyle_captions", make::RestyleCaptions, make::restyle_captions, "Change a caption track's look (subtitle, highlight, word_pop), size, colors, font, position or burn-in."),
    tool!(read "export_timeline", make::ExportTimeline, make::export_timeline, "Interchange: write the sequence as FCPXML, EDL, OTIO or Premiere XML (xmeml) or its captions (srt, vtt) to a file."),
    tool!(read "export_queue", export::ExportQueueArgs, export::export_queue, "Export presets (ids) and the render queue's jobs with their state."),
    tool!(read "queue_export", export::QueueExport, export::queue_export, "Render the sequence (or a range) to a video or audio file on the export queue: a preset plus any custom codec, size, fps, CRF or bitrate, and audio settings. Runs on the render helper."),
    // Track folders
    tool!(edit "track_folder", organize::TrackFolderArgs, organize::track_folder, "Track folders (nest, collapse) and groups (shared mute/solo/lock): create, add/remove tracks, rename, collapse, expand, delete, mute, solo, lock. get_project lists them."),
    // Batch
    ToolDef { name: "batch", description: "Apply several edit calls in order as one step: all of them or none. Each call is {\"tool\": name, \"args\": {...}} using any edit tool above. Later calls see the results of earlier ones, so use times that are valid after the earlier edits (or use ripple_delete ranges, which handle that for you).", schema: schema::<Batch>, run: Run::Edit(batch) },
];

pub fn find(name: &str) -> Option<&'static ToolDef> {
    let name = name.strip_prefix("mcp__razor__").unwrap_or(name);
    TOOLS.iter().find(|t| t.name == name)
}

/// Run a tool by name. Errors are messages for Claude (what was wrong and what to do).
pub fn call(ctx: &Ctx, name: &str, args: J) -> Result<Reply, String> {
    let t = find(name).ok_or_else(|| format!("no tool named {name}"))?;
    let args = if args.is_null() { J::Object(Map::new()) } else { args };
    match t.run {
        Run::Read(f) => f(ctx, args),
        Run::Edit(prep) => {
            let op = prep(ctx, args)?;
            let applied = ctx.apply(&format!("AI: {}", t.name), op)?;
            Ok(Reply::json(applied.result))
        }
        Run::Mixed(prep) => match prep(ctx, args)? {
            Prepared::Reply(r) => Ok(r),
            Prepared::Edit(op) => {
                let applied = ctx.apply(&format!("AI: {}", t.name), op)?;
                Ok(Reply::json(applied.result))
            }
        },
    }
}

/// Read-kind tools (no undo step) that still act outside the project: not marked read-only.
const SIDE_EFFECTS: &[&str] = &["queue_export"];

/// The MCP tool list (built once).
pub fn mcp_tools() -> Vec<rmcp::model::Tool> {
    static LIST: OnceLock<Vec<rmcp::model::Tool>> = OnceLock::new();
    LIST.get_or_init(|| {
        TOOLS
            .iter()
            .map(|t| {
                // Only the hint that differs from the MCP defaults Claude Code acts on: read
                // tools are read-only (they may run in parallel). Every razor tool is allowed.
                let tool = rmcp::model::Tool::new(t.name, t.description, t.input_schema());
                if t.is_edit() || SIDE_EFFECTS.contains(&t.name) { tool } else { tool.with_annotations(rmcp::model::ToolAnnotations::new().read_only(true)) }
            })
            .collect()
    })
    .clone()
}

/// JSON schema for an argument struct: subschemas inlined, and `format` / `title` / `$schema`
/// keywords dropped (Claude doesn't need them and they cost tokens on every request).
pub fn schema<T: JsonSchema>() -> Arc<Map<String, J>> {
    let settings = schemars::generate::SchemaSettings::draft2020_12().with(|s| {
        s.inline_subschemas = true;
        s.meta_schema = None;
    });
    let schema = settings.into_generator().into_root_schema_for::<T>();
    let mut v = serde_json::to_value(schema).expect("schema serializes");
    // Optional fields are simply left out, so `null` alternatives are noise: drop them.
    fn strip(v: &mut J) {
        match v {
            J::Object(o) => {
                // false: unknown fields are still refused when the arguments are parsed.
                // true: the default.
                if matches!(o.get("additionalProperties"), Some(J::Bool(_))) {
                    o.remove("additionalProperties");
                }
                // Unsigned integers say minimum 0 and flags default false: both go without saying.
                if o.get("minimum").and_then(|m| m.as_f64()) == Some(0.0) && o.get("type").and_then(|t| t.as_str()) == Some("integer") {
                    o.remove("minimum");
                }
                if o.get("default") == Some(&J::Bool(false)) {
                    o.remove("default");
                }
                for k in ["format", "title", "$schema"] {
                    if o.get(k).map(|x| x.is_string()).unwrap_or(false) {
                        o.remove(k);
                    }
                }
                if o.get("default").map(|d| d.is_null()).unwrap_or(false) {
                    o.remove("default");
                }
                if let Some(J::Array(types)) = o.get_mut("type") {
                    types.retain(|t| t != "null");
                    if types.len() == 1 {
                        let t = types.remove(0);
                        o.insert("type".into(), t);
                    }
                }
                if let Some(J::Array(e)) = o.get_mut("enum") {
                    e.retain(|x| !x.is_null());
                }
                if let Some(J::Array(any)) = o.get_mut("anyOf") {
                    any.retain(|s| s.get("type").map(|t| t != "null").unwrap_or(true));
                    if any.len() == 1 {
                        if let Some(J::Object(only)) = any.pop() {
                            o.remove("anyOf");
                            for (k, x) in only {
                                o.entry(k).or_insert(x);
                            }
                        }
                    }
                }
                for (_, x) in o.iter_mut() {
                    strip(x);
                }
            }
            J::Array(a) => a.iter_mut().for_each(strip),
            _ => {}
        }
    }
    strip(&mut v);
    match v {
        J::Object(mut o) => {
            o.entry("type").or_insert(J::String("object".into()));
            o.entry("properties").or_insert(J::Object(Map::new()));
            Arc::new(o)
        }
        _ => Arc::new(Map::new()),
    }
}

pub(crate) fn parse<T: DeserializeOwned>(tool: &str, v: J) -> Result<T, String> {
    serde_json::from_value(v).map_err(|e| format!("bad arguments for {tool}: {e}"))
}

// ---------------------------------------------------------------- batch ----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BatchCall {
    /// Name of an edit tool, e.g. "split" or "set_param".
    tool: String,
    /// That tool's arguments.
    #[serde(default)]
    args: J,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Batch {
    /// Edit calls, applied in order.
    calls: Vec<BatchCall>,
}

fn batch(ctx: &Ctx, args: J) -> Result<Op, String> {
    let a: Batch = parse("batch", args)?;
    if a.calls.is_empty() {
        return Err("batch needs at least one call".into());
    }
    let mut ops: Vec<(String, Op)> = Vec::with_capacity(a.calls.len());
    for (i, c) in a.calls.into_iter().enumerate() {
        let t = find(&c.tool).ok_or_else(|| format!("call {} names no tool {}", i + 1, c.tool))?;
        if t.name == "batch" {
            return Err("batches can't nest".into());
        }
        let args = if c.args.is_null() { J::Object(Map::new()) } else { c.args };
        let op = match t.run {
            Run::Edit(prep) => prep(ctx, args).map_err(|e| format!("call {} ({}): {e}", i + 1, t.name))?,
            Run::Mixed(prep) => match prep(ctx, args).map_err(|e| format!("call {} ({}): {e}", i + 1, t.name))? {
                Prepared::Edit(op) => op,
                Prepared::Reply(_) => return Err(format!("call {} ({}) is a dry run; run it on its own", i + 1, t.name)),
            },
            Run::Read(_) => return Err(format!("call {} ({}) is not an edit tool; batch only takes edits", i + 1, t.name)),
        };
        ops.push((t.name.to_string(), op));
    }
    let n = ops.len();
    Ok(Box::new(move |p: &mut Project| {
        let mut summaries = Vec::with_capacity(n);
        let mut touched = Vec::new();
        let mut seq = None;
        let mut results = Vec::with_capacity(n);
        for (i, (name, op)) in ops.into_iter().enumerate() {
            let d = op(p).map_err(|e| format!("call {} ({name}) failed: {e}. Nothing in the batch was applied.", i + 1))?;
            summaries.push(d.summary.clone());
            seq.get_or_insert(d.seq);
            for t in d.touched {
                if !touched.contains(&t) {
                    touched.push(t);
                }
            }
            let mut r = d.data;
            r.insert("did".into(), J::String(d.summary));
            results.push(J::Object(r));
        }
        let seq = seq.unwrap();
        let mut done = Done::new(seq, format!("batch of {n}: {}", summaries.join("; ")));
        done.touched = touched;
        Ok(done.with("calls", J::Array(results)))
    }))
}

// ---------------------------------------------------------------- helpers ----

/// Seconds rounded to the millisecond for output.
pub(crate) fn r3(x: f64) -> f64 {
    let r = (x * 1000.0).round() / 1000.0;
    if r == 0.0 { 0.0 } else { r }
}

pub(crate) fn secs(t: Time) -> f64 {
    r3(t.secs())
}

pub(crate) fn e2s(e: EditError) -> String {
    match e {
        EditError::NotFound(s) => format!("not found: {s} (call get_project for current ids)"),
        EditError::Locked => "that track is locked".into(),
        EditError::Invalid(s) => s,
    }
}

pub(crate) fn seq_of(p: &Project, s: Option<&str>) -> Result<SequenceId, String> {
    match s {
        Some(s) => {
            let id: SequenceId = s.parse().map_err(|_| format!("bad sequence id {s}"))?;
            p.sequence(id).map(|q| q.id).ok_or_else(|| format!("no sequence {s}"))
        }
        None => p
            .active_sequence
            .filter(|id| p.sequence(*id).is_some())
            .or_else(|| p.sequences.first().map(|s| s.id))
            .ok_or_else(|| "the project has no sequence".to_string()),
    }
}

pub(crate) fn parse_item(s: &str) -> Result<ItemId, String> {
    s.trim().parse().map_err(|_| format!("bad item id {s:?} (items look like c12)"))
}

pub(crate) fn parse_media(p: &Project, s: &str) -> Result<MediaId, String> {
    let id: MediaId = s.trim().parse().map_err(|_| format!("bad media id {s:?} (media look like m3)"))?;
    p.media(id).map(|m| m.id).ok_or_else(|| format!("no media {s} (call list_media)"))
}

/// The sequence that holds `item`: the given one, else the active one, else any.
pub(crate) fn seq_with_item(p: &Project, seq: Option<&str>, item: ItemId) -> Result<SequenceId, String> {
    if seq.is_some() {
        let s = seq_of(p, seq)?;
        return if p.sequence(s).and_then(|q| q.item(item)).is_some() { Ok(s) } else { Err(format!("no item {item} in sequence {s}")) };
    }
    if let Some(a) = p.active().filter(|s| s.item(item).is_some()) {
        return Ok(a.id);
    }
    p.sequences.iter().find(|s| s.item(item).is_some()).map(|s| s.id).ok_or_else(|| format!("no item {item} (call get_project for current ids)"))
}

pub(crate) fn rate_of(p: &Project, seq: SequenceId) -> Rate {
    p.sequence(seq).map(|s| s.settings.rate).unwrap_or_default()
}

/// Timeline seconds to a frame-snapped `Time` (never negative).
pub(crate) fn at(p: &Project, seq: SequenceId, s: f64) -> Result<Time, String> {
    if !s.is_finite() {
        return Err("time must be a number of seconds".into());
    }
    Ok(Time::from_secs(s.max(0.0)).round_frame(rate_of(p, seq)))
}

/// A signed offset in seconds, frame-snapped.
pub(crate) fn delta(p: &Project, seq: SequenceId, s: f64) -> Result<Time, String> {
    if !s.is_finite() {
        return Err("offset must be a number of seconds".into());
    }
    let r = rate_of(p, seq);
    let t = Time::from_secs(s.abs()).round_frame(r);
    Ok(if s < 0.0 { -t } else { t })
}

/// A positive length in seconds, frame-snapped, at least one frame.
pub(crate) fn length(p: &Project, seq: SequenceId, s: f64) -> Result<Time, String> {
    if !(s > 0.0) || !s.is_finite() {
        return Err("duration must be above 0 seconds".into());
    }
    let r = rate_of(p, seq);
    Ok(Time::from_secs(s).round_frame(r).max(r.frame_duration()))
}

/// Resolve a track by id (t5) or name (V1, a2). With `create`, a name one or more past the
/// last track of that kind adds tracks until it exists.
pub(crate) fn track_ref(p: &mut Project, seq: SequenceId, r: &str, create: bool) -> Result<TrackId, String> {
    let r = r.trim();
    let s = p.seq(seq).map_err(e2s)?;
    if let Some(t) = s.tracks().find(|t| t.name.eq_ignore_ascii_case(r) || t.id.to_string() == r) {
        return Ok(t.id);
    }
    let upper = r.to_ascii_uppercase();
    let (kind, n) = match (upper.chars().next(), upper.get(1..).unwrap_or("").parse::<usize>()) {
        (Some('V'), Ok(n)) if n >= 1 => (TrackKind::Video, n),
        (Some('A'), Ok(n)) if n >= 1 => (TrackKind::Audio, n),
        _ => return Err(format!("no track {r} (tracks are named V1, V2, A1... or ids like t5)")),
    };
    if !create {
        return Err(format!("no track {r}"));
    }
    if n > 16 {
        return Err(format!("{r} is too many tracks"));
    }
    loop {
        let s = p.seq(seq).map_err(e2s)?;
        let list = if kind == TrackKind::Video { &s.video_tracks } else { &s.audio_tracks };
        if list.len() >= n {
            return Ok(list[n - 1].id);
        }
        p.add_track(seq, kind, None).map_err(e2s)?;
    }
}

/// Read-only track lookup on a snapshot.
pub(crate) fn track_lookup(s: &Sequence, r: &str) -> Option<TrackId> {
    let r = r.trim();
    s.tracks().find(|t| t.name.eq_ignore_ascii_case(r) || t.id.to_string() == r).map(|t| t.id)
}

pub(crate) fn hex(c: Rgba) -> String {
    c.to_hex()
}

pub(crate) fn color(s: &str) -> Result<Rgba, String> {
    let named = match s.trim().to_ascii_lowercase().as_str() {
        "white" => Some(Rgba::WHITE),
        "black" => Some(Rgba::BLACK),
        "red" => Rgba::hex("#ff3b30"),
        "yellow" => Rgba::hex("#ffd60a"),
        "green" => Rgba::hex("#34c759"),
        "blue" => Rgba::hex("#0a84ff"),
        "orange" => Rgba::hex("#ff9f0a"),
        "transparent" => Some(Rgba::TRANSPARENT),
        _ => None,
    };
    named.or_else(|| Rgba::hex(s.trim())).ok_or_else(|| format!("bad color {s:?}; use \"#rrggbb\" or \"#rrggbbaa\""))
}

/// JSON from Claude to a parameter value. The descriptor check in razor-core coerces it
/// further (numbers to ints, strings to choices, hex strings to colors).
pub(crate) fn to_value(v: &J) -> Result<Value, String> {
    Ok(match v {
        J::Number(n) => Value::Float(n.as_f64().unwrap_or(0.0)),
        J::Bool(b) => Value::Bool(*b),
        J::String(s) => Value::Text(s.clone()),
        J::Array(a) if a.len() == 2 && a.iter().all(|x| x.is_number()) => Value::Vec2([a[0].as_f64().unwrap(), a[1].as_f64().unwrap()]),
        J::Array(a) if a.iter().all(|x| x.as_array().map(|p| p.len() == 2).unwrap_or(false)) => {
            Value::Points(a.iter().map(|x| [x[0].as_f64().unwrap_or(0.0), x[1].as_f64().unwrap_or(0.0)]).collect())
        }
        J::Object(o) if o.contains_key("r") && o.contains_key("g") && o.contains_key("b") => {
            let f = |k: &str| o.get(k).and_then(|x| x.as_f64()).unwrap_or(1.0) as f32;
            Value::Color(Rgba { r: f("r"), g: f("g"), b: f("b"), a: f("a") })
        }
        J::Object(o) if o.contains_key("points") => {
            let pts = o["points"].as_array().ok_or("curve points must be [[x, y], ...]")?;
            Value::Curve(Curve {
                points: pts.iter().map(|x| [x[0].as_f64().unwrap_or(0.0), x[1].as_f64().unwrap_or(0.0)]).collect(),
                periodic: o.get("periodic").and_then(|x| x.as_bool()).unwrap_or(false),
            })
        }
        _ => return Err(format!("can't use {v} as a parameter value")),
    })
}

/// A parameter value as compact JSON for Claude.
pub(crate) fn from_value(v: &Value) -> J {
    match v {
        Value::Float(x) => json!(r3(*x)),
        Value::Int(i) => json!(i),
        Value::Bool(b) => json!(b),
        Value::Color(c) => json!(hex(*c)),
        Value::Vec2([x, y]) => json!([r3(*x), r3(*y)]),
        Value::Text(s) | Value::Choice(s) | Value::Path(s) => json!(s),
        Value::Curve(c) => json!({"points": c.points}),
        Value::Points(p) => json!(p),
    }
}

pub(crate) fn value_type(v: &Value) -> &'static str {
    match v {
        Value::Float(_) => "number",
        Value::Int(_) => "integer",
        Value::Bool(_) => "bool",
        Value::Color(_) => "color",
        Value::Vec2(_) => "[x, y]",
        Value::Text(_) => "text",
        Value::Choice(_) => "choice",
        Value::Curve(_) => "curve",
        Value::Path(_) => "file path",
        Value::Points(_) => "points",
    }
}

pub(crate) const INTRINSIC: &[&str] = &["razor.transform", "razor.opacity", "razor.volume", "razor.pan"];

/// Short names Claude may use for effect kinds.
pub(crate) fn effect_kind(s: &str) -> String {
    let s = s.trim();
    if s.starts_with("razor.") {
        return s.to_string();
    }
    match s {
        "transform" | "opacity" | "volume" | "pan" => format!("razor.{s}"),
        _ => {
            for prefix in ["razor.", "razor.transition.", "razor.color.", "razor.audio.", "razor.gen."] {
                let k = format!("{prefix}{s}");
                if registry::get(&k).is_some() {
                    return k;
                }
            }
            s.to_string()
        }
    }
}

/// Summary of a tool call for the Ask AI panel: tool name plus the arguments that matter.
pub fn summarize_call(name: &str, input: &J) -> String {
    let name = name.strip_prefix("mcp__razor__").unwrap_or(name);
    let f = |k: &str| input.get(k).and_then(|v| v.as_f64());
    let s = |k: &str| input.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let n = |k: &str| input.get(k).and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
    let t = |x: f64| format!("{x:.2}s");
    match name {
        "look" => {
            let times: Vec<String> = input.get("times").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_f64()).map(t).collect()).unwrap_or_default();
            format!("look at {}", times.join(", "))
        }
        "review_cut" => match (f("start"), f("end")) {
            (Some(a), Some(b)) => format!("review the cut {}-{}", t(a), t(b)),
            _ => "review the cut".into(),
        },
        "split" => format!("split at {}", f("at").map(t).unwrap_or_default()),
        "trim" => format!(
            "trim {} {} {}",
            s("item").unwrap_or_default(),
            s("edge").unwrap_or_default(),
            f("to").map(|x| format!("to {}", t(x))).or_else(|| f("by").map(|x| format!("by {x:+.2}s"))).unwrap_or_default()
        ),
        "ripple_delete" => {
            if n("ranges") > 0 {
                let total: f64 = input["ranges"].as_array().unwrap().iter().filter_map(|r| Some(r.get(1)?.as_f64()? - r.get(0)?.as_f64()?)).sum();
                format!("ripple delete {} ranges ({total:.2}s)", n("ranges"))
            } else if n("items") > 0 {
                format!("ripple delete {} items", n("items"))
            } else {
                format!("ripple delete {}-{}", f("start").map(t).unwrap_or_default(), f("end").map(t).unwrap_or_default())
            }
        }
        "delete" | "fade" | "set_volume" | "nest" => format!("{name} {} items", n("items")),
        "move" => format!(
            "move {} items {}",
            n("items"),
            f("to").map(|x| format!("to {}", t(x))).or_else(|| f("by").map(|x| format!("by {x:+.2}s"))).or_else(|| s("track").map(|x| format!("to {x}"))).unwrap_or_default()
        ),
        "add_clip" => format!("add {} at {}", s("media").unwrap_or_default(), f("at").map(t).unwrap_or_default()),
        "set_speed" => format!("speed {} to {}x", s("item").unwrap_or_default(), f("rate").unwrap_or(1.0)),
        "set_param" | "set_keyframe" => format!("{} {}.{} = {}", s("item").unwrap_or_default(), s("effect").unwrap_or_default(), s("param").unwrap_or_default(), input.get("value").map(|v| v.to_string()).unwrap_or_default()),
        "add_effect" => format!("add {} to {}", s("effect").unwrap_or_default(), s("item").unwrap_or_default()),
        "add_title" => format!("title \"{}\" at {}", s("text").unwrap_or_default().chars().take(40).collect::<String>(), f("start").map(t).unwrap_or_default()),
        "add_captions" => "add captions".into(),
        "duck_music" => "duck music under speech".into(),
        "transcript" | "find_silences" | "find_scenes" | "find_beats" => {
            format!("{name}{}", s("media").map(|m| format!(" {m}")).unwrap_or_default())
        }
        "search_transcript" => format!("search \"{}\"", s("query").unwrap_or_default()),
        "batch" => {
            let names: Vec<String> = input.get("calls").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|c| c.get("tool").and_then(|x| x.as_str()).map(str::to_string)).collect()).unwrap_or_default();
            format!("batch: {}", names.join(", "))
        }
        "set_canvas" => format!("canvas {}", s("preset").unwrap_or_else(|| format!("{}x{}", f("width").unwrap_or(0.0), f("height").unwrap_or(0.0)))),
        "add_template" => format!("template {} at {}", s("template").unwrap_or_default(), f("at").map(t).unwrap_or_default()),
        "update_template" => format!("update template {}", s("item").unwrap_or_default()),
        "generate_voiceover" => format!("voiceover \"{}\" at {}", s("text").unwrap_or_default().chars().take(40).collect::<String>(), f("at").map(t).unwrap_or_default()),
        "search_footage" => format!("search footage \"{}\"", s("query").unwrap_or_default()),
        "remove_silences_and_fillers" => {
            let what = if input.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(false) { "preview cuts of" } else { "cut" };
            let on = |k: &str| input.get(k).and_then(|v| v.as_bool()).unwrap_or(true);
            let target = match (on("silences"), on("fillers")) {
                (true, false) => "silences",
                (false, true) => "fillers",
                _ => "silences and fillers",
            };
            format!("{what} {target}{}", if n("items") > 0 { format!(" in {} items", n("items")) } else { String::new() })
        }
        "remix_music" => format!("remix {} to {}", s("item").unwrap_or_default(), f("target_seconds").map(t).unwrap_or_default()),
        "cut_to_beat" => if n("items") > 0 { format!("cut {} clips to the beat", n("items")) } else { "snap cuts to the beat".into() },
        "highlights_reel" => format!("highlights reel of {}", f("target_seconds").map(t).unwrap_or_default()),
        "reframe_sequence" => format!("reframe to {}", s("aspect").unwrap_or_default()),
        "reframe_clip" | "mask_person" | "mask_object" | "multicam_auto_switch" => format!("{} {}", name.replace('_', " "), s("item").unwrap_or_default()),
        "enhance_speech" | "isolate_voice" => format!("{} on {} items", name.replace('_', " "), n("items")),
        "normalize_loudness" => format!("normalize to {} LUFS", f("target_lufs").unwrap_or(-14.0)),
        "export_timeline" => format!("export {}", s("format").unwrap_or_default()),
        "sequence" => format!("{} sequence{}", s("action").unwrap_or_default(), s("name").or_else(|| s("sequence")).map(|x| format!(" {x}")).unwrap_or_default()),
        "source_edit" => format!("{} {}{}", s("mode").unwrap_or_default().replace('_', " "), s("media").or_else(|| s("source_sequence")).unwrap_or_default(), f("at").map(|x| format!(" at {}", t(x))).unwrap_or_default()),
        "close_up" => format!("close up at {}", f("at").map(t).unwrap_or_default()),
        "edit_cues" => format!("edit cues{}", s("track").map(|x| format!(" on {x}")).unwrap_or_default()),
        "import_captions" => format!("import captions {}", s("path").map(|x| x.rsplit(['/', '\\']).next().unwrap_or("").to_string()).unwrap_or_default()),
        "edit_keyframes" => format!("{} keyframes {}.{}", s("action").unwrap_or_default(), s("item").unwrap_or_default(), s("param").unwrap_or_default()),
        "audio_fade" => format!("audio fade {} items", n("items")),
        "volume_keyframes" => format!("{} volume keys on {}", n("keys"), s("item").unwrap_or_default()),
        "queue_export" => format!("export {}{}", s("preset").or_else(|| s("container")).unwrap_or_else(|| "video".into()), s("video_codec").map(|x| format!(" {x}")).unwrap_or_default()),
        "unnest" => format!("break apart {}", s("item").unwrap_or_default()),
        "frame_hold" => format!("frame hold {} at {}", s("item").unwrap_or_default(), f("at").map(t).unwrap_or_default()),
        "group" => format!("{} {} items", if input.get("ungroup").and_then(|v| v.as_bool()).unwrap_or(false) { "ungroup" } else { "group" }, n("items")),
        "add_adjustment_layer" => format!("adjustment layer at {}", f("start").map(t).unwrap_or_default()),
        "add_marker" | "edit_marker" => format!("{} {}", name.replace('_', " "), s("name").or_else(|| s("marker")).unwrap_or_default()).trim_end().to_string(),
        _ => name.replace('_', " "),
    }
}
