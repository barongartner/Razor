//! Sequences (timelines), tracks, items on tracks, effects, transitions, markers, titles,
//! captions and multicam.

use crate::ids::*;
use crate::media::Label;
use crate::time::{Rate, Time, TimeRange};
use crate::value::{Param, Rgba, Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SequenceSettings {
    pub width: u32,
    pub height: u32,
    pub rate: Rate,
    pub sample_rate: u32,
    pub channels: u16,
    pub background: Rgba,
    /// Working space and how HDR clips are tone mapped (see `color_mgmt`).
    #[serde(default)]
    pub color: crate::color_mgmt::SequenceColor,
}

impl Default for SequenceSettings {
    fn default() -> Self {
        SequenceSettings {
            width: 1080,
            height: 1920,
            rate: Rate::FPS_30,
            sample_rate: 48000,
            channels: 2,
            background: Rgba::BLACK,
            color: Default::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sequence {
    pub id: SequenceId,
    pub name: String,
    pub settings: SequenceSettings,
    /// Bottom to top: index 0 is V1.
    pub video_tracks: Vec<Track>,
    /// A1 first.
    pub audio_tracks: Vec<Track>,
    #[serde(default)]
    pub markers: Vec<Marker>,
    #[serde(default)]
    pub captions: Vec<CaptionTrack>,
    /// Sequence in/out marks (three-point editing, export range).
    #[serde(default)]
    pub mark_in: Option<Time>,
    #[serde(default)]
    pub mark_out: Option<Time>,
    /// Audio master bus effects.
    #[serde(default)]
    pub master_effects: Vec<EffectInstance>,
    #[serde(default)]
    pub master_volume_db: f32,
    /// Final Cut auditions: alternate takes for items in this sequence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auditions: Vec<crate::ops::Audition>,
    /// Fairlight folder tracks and track groups.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub track_folders: Vec<crate::ops::TrackFolder>,
    /// Audio roles set on single items (they override the track's role).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub item_roles: Vec<crate::ops::ItemRole>,
    /// The first video clip put on this empty sequence sets its frame size and rate (Final
    /// Cut's "based on first video clip"). Cleared once that happens or when the settings are
    /// set by hand.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shape_from_first_clip: bool,
}

impl Sequence {
    pub fn tracks(&self) -> impl Iterator<Item = &Track> {
        self.video_tracks.iter().chain(self.audio_tracks.iter())
    }
    pub fn tracks_mut(&mut self) -> impl Iterator<Item = &mut Track> {
        self.video_tracks.iter_mut().chain(self.audio_tracks.iter_mut())
    }
    pub fn track(&self, id: TrackId) -> Option<&Track> {
        self.tracks().find(|t| t.id == id)
    }
    pub fn track_mut(&mut self, id: TrackId) -> Option<&mut Track> {
        self.tracks_mut().find(|t| t.id == id)
    }
    /// Track holding the item.
    pub fn track_of(&self, item: ItemId) -> Option<&Track> {
        self.tracks().find(|t| t.items.iter().any(|i| i.id == item))
    }
    pub fn item(&self, id: ItemId) -> Option<&Item> {
        self.tracks().flat_map(|t| t.items.iter()).find(|i| i.id == id)
    }
    pub fn item_mut(&mut self, id: ItemId) -> Option<&mut Item> {
        self.tracks_mut().flat_map(|t| t.items.iter_mut()).find(|i| i.id == id)
    }
    /// End of the last item on any track.
    pub fn duration(&self) -> Time {
        self.tracks().flat_map(|t| t.items.last()).map(|i| i.end()).max().unwrap_or(Time::ZERO)
    }
    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.tracks().flat_map(|t| t.items.iter())
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Video,
    Audio,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: TrackId,
    pub kind: TrackKind,
    pub name: String,
    /// Sorted by start, never overlapping.
    pub items: Vec<Item>,
    /// Transitions sit on cuts between items on this track (or at an item's head or tail).
    #[serde(default)]
    pub transitions: Vec<Transition>,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default)]
    pub locked: bool,
    /// Video track eye toggle.
    #[serde(default)]
    pub hidden: bool,
    /// Ripple edits on other tracks also shift this one.
    #[serde(default = "yes")]
    pub sync_lock: bool,
    /// Source patching target for insert/overwrite.
    #[serde(default)]
    pub target: bool,
    /// Audio tracks: fader and pan, plus track effects.
    #[serde(default)]
    pub volume_db: f32,
    #[serde(default)]
    pub pan: f32,
    #[serde(default)]
    pub effects: Vec<EffectInstance>,
    /// Audio tracks: the role (dialogue, music, effects, custom) every item on it has unless the
    /// item sets its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<crate::ops::AudioRole>,
}

fn yes() -> bool {
    true
}

impl Track {
    pub fn new(id: TrackId, kind: TrackKind, name: impl Into<String>) -> Track {
        Track {
            id,
            kind,
            name: name.into(),
            items: Vec::new(),
            transitions: Vec::new(),
            muted: false,
            solo: false,
            locked: false,
            hidden: false,
            sync_lock: true,
            target: false,
            volume_db: 0.0,
            pan: 0.0,
            effects: Vec::new(),
            role: None,
        }
    }
    /// Index of the item covering `t`.
    pub fn item_at(&self, t: Time) -> Option<usize> {
        let i = self.items.partition_point(|it| it.start <= t);
        (i > 0 && self.items[i - 1].end() > t).then(|| i - 1)
    }
    pub fn index_of(&self, id: ItemId) -> Option<usize> {
        self.items.iter().position(|i| i.id == id)
    }
    pub fn sort(&mut self) {
        self.items.sort_by_key(|i| i.start);
        self.transitions.sort_by_key(|t| t.at);
    }
    pub fn end(&self) -> Time {
        self.items.last().map(|i| i.end()).unwrap_or(Time::ZERO)
    }
    /// Where a transition on this track plays. On a cut with a clip each side that is
    /// `Transition::range`. With a clip on one side only (a fade from or to black) it always
    /// sits inside that clip, whatever its alignment: a fade in starts at the clip's head and a
    /// fade out ends at its tail. Centred, half of it would play before the clip exists.
    pub fn transition_range(&self, x: &Transition) -> TimeRange {
        let from = self.items.iter().any(|i| i.end() == x.at);
        let to = self.items.iter().any(|i| i.start == x.at);
        match (from, to) {
            (false, true) => TimeRange::at(x.at, x.duration),
            (true, false) => TimeRange::at(x.at - x.duration, x.duration),
            _ => x.range(),
        }
    }
}

/// Something on a track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: ItemId,
    pub name: String,
    /// Timeline position of the first frame.
    pub start: Time,
    pub duration: Time,
    pub kind: ItemKind,
    /// Applied in order. Intrinsic effects (`razor.transform`, `razor.opacity`, `razor.volume`,
    /// `razor.pan`) come first and are always present on items that need them.
    #[serde(default)]
    pub effects: Vec<EffectInstance>,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Items sharing a link move, trim and delete together (video with its audio).
    #[serde(default)]
    pub link: Option<LinkId>,
    #[serde(default)]
    pub group: Option<GroupId>,
    #[serde(default)]
    pub label: Label,
    /// Markers in item-local time.
    #[serde(default)]
    pub markers: Vec<Marker>,
}

impl Item {
    pub fn end(&self) -> Time {
        self.start + self.duration
    }
    pub fn range(&self) -> TimeRange {
        TimeRange::at(self.start, self.duration)
    }
    pub fn effect(&self, kind: &str) -> Option<&EffectInstance> {
        self.effects.iter().find(|e| e.kind == kind)
    }
    pub fn effect_mut(&mut self, kind: &str) -> Option<&mut EffectInstance> {
        self.effects.iter_mut().find(|e| e.kind == kind)
    }
    pub fn effect_by_id_mut(&mut self, id: EffectId) -> Option<&mut EffectInstance> {
        self.effects.iter_mut().find(|e| e.id == id)
    }
    pub fn speed(&self) -> Option<&Speed> {
        match &self.kind {
            ItemKind::Media { speed, .. } | ItemKind::Nested { speed, .. } => Some(speed),
            _ => None,
        }
    }
    pub fn source_in(&self) -> Option<Time> {
        match &self.kind {
            ItemKind::Media { source_in, .. }
            | ItemKind::Nested { source_in, .. }
            | ItemKind::Multicam { source_in, .. } => Some(*source_in),
            _ => None,
        }
    }
    pub fn source_in_mut(&mut self) -> Option<&mut Time> {
        match &mut self.kind {
            ItemKind::Media { source_in, .. }
            | ItemKind::Nested { source_in, .. }
            | ItemKind::Multicam { source_in, .. } => Some(source_in),
            _ => None,
        }
    }
    /// Source time shown at item-local time `local`, after speed, reverse and time remapping.
    /// None for items with no source (titles, shapes, generators, adjustment layers).
    pub fn source_time(&self, local: Time) -> Option<Time> {
        let source_in = self.source_in()?;
        let speed = self.speed().cloned().unwrap_or_default();
        Some(speed.map(source_in, local, self.duration))
    }
    /// Source time of the picture drawn for the output frame that starts at item-local `local`
    /// and lasts `frame`. Playing forward that is the source time at the frame's start. Playing
    /// backwards (reverse, or a time remap running down) the frame covers source from
    /// `source_time(local + frame)` up to `source_time(local)`, so it is the low end: a reversed
    /// clip opens on the last frame of its range and closes on the first, never on the frame
    /// past its out point. Use this for pictures; sound keeps `source_time`.
    pub fn frame_source_time(&self, local: Time, frame: Time) -> Option<Time> {
        let a = self.source_time(local)?;
        let backwards = self.speed().map(|s| s.reverse || !s.remap.is_empty()).unwrap_or(false);
        if !backwards || frame <= Time::ZERO {
            return Some(a);
        }
        Some(a.min(self.source_time(local + frame)?))
    }
    /// Source span used by the item (how much media it consumes).
    pub fn source_span(&self) -> Time {
        match self.speed() {
            Some(s) if !s.remap.is_empty() => {
                let a = s.map(Time::ZERO, Time::ZERO, self.duration);
                let b = s.map(Time::ZERO, self.duration, self.duration);
                (b - a).abs()
            }
            Some(s) => self.duration.scale(s.rate.abs()),
            None => self.duration,
        }
    }
    pub fn media(&self) -> Option<MediaId> {
        match &self.kind {
            ItemKind::Media { media, .. } => Some(*media),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemKind {
    /// A clip from a media file. Video and audio of the same file are two linked items.
    Media {
        media: MediaId,
        source_in: Time,
        #[serde(default)]
        speed: Speed,
        stream: Stream,
    },
    /// Another sequence used as a clip (nested sequence / compound clip).
    Nested {
        sequence: SequenceId,
        source_in: Time,
        #[serde(default)]
        speed: Speed,
    },
    /// A multicam clip showing one angle. `source_in` is multicam time.
    Multicam {
        multicam: MulticamId,
        source_in: Time,
        angle: u32,
        /// Audio items of a multicam clip pick their angle here.
        #[serde(default)]
        audio_angle: Option<u32>,
    },
    Title(Title),
    Shape(Shape),
    /// Color matte, gradient, bars, noise: `effect.kind` is a generator id in the registry.
    Generator(EffectInstance),
    /// Applies its effects to everything composited below it.
    Adjustment,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Stream {
    Video,
    Audio { index: u32 },
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameBlend {
    /// Nearest frame. Fastest.
    #[default]
    Nearest,
    /// Crossfade neighbouring frames.
    Blend,
    /// Motion-interpolated frames, rendered ahead of time on the helper.
    OpticalFlow,
}

/// Speed, reverse, freeze and time remapping (speed ramps).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Speed {
    /// 1.0 is normal speed, 0.5 is half speed, 0.0 holds `source_in` (freeze frame).
    pub rate: f64,
    #[serde(default)]
    pub reverse: bool,
    /// When not empty, overrides `rate`: maps item-local time to source time offset from
    /// `source_in`, interpolating between keys with each key's easing. Speed ramps live here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remap: Vec<RemapKey>,
    #[serde(default)]
    pub frame_blend: FrameBlend,
    #[serde(default = "yes")]
    pub maintain_pitch: bool,
}

impl Default for Speed {
    fn default() -> Self {
        Speed { rate: 1.0, reverse: false, remap: Vec::new(), frame_blend: FrameBlend::Nearest, maintain_pitch: true }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemapKey {
    /// Item-local timeline time.
    pub t: Time,
    /// Source offset from `source_in` shown at `t`.
    pub source: Time,
    #[serde(default)]
    pub interp: crate::value::Interp,
}

impl Speed {
    pub fn is_normal(&self) -> bool {
        self.rate == 1.0 && !self.reverse && self.remap.is_empty()
    }
    /// Speed (source per timeline time, negative running backwards) a time remap ends on: the
    /// slope of its last segment at the last key. 0 for a hold, or with fewer than two keys.
    /// Time after the last key plays on at this speed.
    pub fn remap_end_rate(&self) -> f64 {
        let k = &self.remap;
        if k.len() < 2 {
            return 0.0;
        }
        let (a, b) = (&k[k.len() - 2], &k[k.len() - 1]);
        let dt = (b.t - a.t).0 as f64;
        if dt <= 0.0 || a.source == b.source {
            return 0.0;
        }
        let avg = (b.source - a.source).0 as f64 / dt;
        // The ease's slope at its end, relative to the straight line.
        use crate::value::Interp;
        let end = |x1: f64, y1: f64, x2: f64, y2: f64| {
            if (1.0 - x2).abs() > 1e-9 {
                (1.0 - y2) / (1.0 - x2)
            } else if (1.0 - x1).abs() > 1e-9 {
                (1.0 - y1) / (1.0 - x1)
            } else {
                1.0
            }
        };
        let f = match a.interp {
            Interp::Hold => return 0.0,
            Interp::Linear => 1.0,
            Interp::EaseIn => end(0.42, 0.0, 1.0, 1.0),
            Interp::EaseOut => end(0.0, 0.0, 0.58, 1.0),
            Interp::EaseInOut => end(0.42, 0.0, 0.58, 1.0),
            Interp::Bezier { x1, y1, x2, y2 } => end(x1, y1, x2, y2),
        };
        let r = avg * f;
        if r.is_finite() { r } else { 0.0 }
    }
    pub fn map(&self, source_in: Time, local: Time, duration: Time) -> Time {
        if !self.remap.is_empty() {
            let k = &self.remap;
            let last = &k[k.len() - 1];
            let off = if local <= k[0].t {
                k[0].source
            } else if local >= last.t {
                // Past the last key the clip keeps going at the speed it ended on (a clip
                // lengthened after a ramp plays on instead of freezing). A hold stays held.
                last.source + (local - last.t).scale(self.remap_end_rate())
            } else {
                let i = k.partition_point(|r| r.t <= local) - 1;
                let (a, b) = (&k[i], &k[i + 1]);
                let frac = (local - a.t).0 as f64 / (b.t - a.t).0.max(1) as f64;
                let e = a.interp.ease(frac);
                Time(a.source.0 + ((b.source.0 - a.source.0) as f64 * e).round() as i64)
            };
            return source_in + off;
        }
        if self.reverse {
            let span = duration.scale(self.rate.abs());
            source_in + span - local.scale(self.rate.abs())
        } else {
            source_in + local.scale(self.rate)
        }
    }
}

/// An effect, transition or generator instance with its parameter values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EffectInstance {
    pub id: EffectId,
    /// Registry id, e.g. `razor.blur.gaussian`.
    pub kind: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub params: BTreeMap<String, Param>,
    /// Limits the effect to the masked area (shape masks, tracked masks, AI masks).
    #[serde(default)]
    pub mask: Option<Mask>,
}

impl EffectInstance {
    pub fn param(&self, name: &str) -> Option<&Param> {
        self.params.get(name)
    }
    pub fn get(&self, name: &str, t: Time) -> Option<Value> {
        self.params.get(name).map(|p| p.eval(t))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mask {
    pub shapes: Vec<MaskShape>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaskShape {
    pub kind: MaskKind,
    /// Rect and ellipse: `[x, y, w, h]` normalized via `rect`; pen: `points`.
    pub rect: Param,
    pub points: Param,
    pub feather: Param,
    pub expansion: Param,
    pub opacity: Param,
    #[serde(default)]
    pub invert: bool,
    /// Combine with the shapes before it.
    #[serde(default)]
    pub mode: MaskMode,
    /// Per-frame offsets from the tracker, item-local time to [dx, dy] normalized.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub track: Vec<(Time, [f64; 2])>,
    /// AI object mask: path to the per-frame matte sequence in the cache.
    #[serde(default)]
    pub matte: Option<String>,
    /// AI masks: what the matte was made from (kind, clicks, frame, source range), so it can
    /// be re-run. Set together with `matte` by `Project::add_matte_mask`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matte_prompt: Option<crate::matte::MattePrompt>,
    /// AI masks: clean-up already baked into the `matte` files.
    #[serde(default, skip_serializing_if = "crate::matte::MatteRefine::is_identity")]
    pub matte_refine: crate::matte::MatteRefine,
}

impl MaskShape {
    /// A shape that uses an AI matte folder. Live feather and expansion start at 0, opacity at
    /// 100 (the matte carries its own refinement).
    pub fn matte(path: impl Into<String>, prompt: crate::matte::MattePrompt, refine: crate::matte::MatteRefine) -> MaskShape {
        MaskShape {
            kind: MaskKind::Matte,
            rect: Param::new(Value::Points(Vec::new())),
            points: Param::new(Value::Points(Vec::new())),
            feather: Param::new(Value::Float(0.0)),
            expansion: Param::new(Value::Float(0.0)),
            opacity: Param::new(Value::Float(100.0)),
            invert: false,
            mode: MaskMode::Add,
            track: Vec::new(),
            matte: Some(path.into()),
            matte_prompt: Some(prompt),
            matte_refine: refine,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskKind {
    Rect,
    Ellipse,
    Pen,
    Matte,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskMode {
    #[default]
    Add,
    Subtract,
    Intersect,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionAlign {
    #[default]
    Center,
    /// Starts at the cut (eats into the incoming clip).
    StartAtCut,
    /// Ends at the cut (eats into the outgoing clip).
    EndAtCut,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    pub id: TransitionId,
    /// Registry id, e.g. `razor.transition.cross_dissolve`.
    pub kind: String,
    /// The cut (or the item head/tail) this transition sits on.
    pub at: Time,
    pub duration: Time,
    #[serde(default)]
    pub align: TransitionAlign,
    #[serde(default)]
    pub params: BTreeMap<String, Param>,
}

impl Transition {
    pub fn range(&self) -> TimeRange {
        let s = match self.align {
            TransitionAlign::Center => self.at - Time(self.duration.0 / 2),
            TransitionAlign::StartAtCut => self.at,
            TransitionAlign::EndAtCut => self.at - self.duration,
        };
        TimeRange::at(s, self.duration)
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerKind {
    #[default]
    Standard,
    Chapter,
    Todo,
    Beat,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub id: MarkerId,
    pub time: Time,
    #[serde(default)]
    pub duration: Time,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub color: Label,
    #[serde(default)]
    pub kind: MarkerKind,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Left,
    #[default]
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shadow {
    pub color: Rgba,
    /// Pixels at 1080p, scaled with the frame.
    pub offset: [f64; 2],
    pub blur: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextStyle {
    pub font: String,
    /// Pixels at a 1080-pixel-high frame; scaled to the sequence size.
    pub size: f64,
    pub weight: u16,
    #[serde(default)]
    pub italic: bool,
    pub color: Rgba,
    #[serde(default)]
    pub stroke: Option<(Rgba, f64)>,
    #[serde(default)]
    pub shadow: Option<Shadow>,
    /// Box behind the text: color and padding in pixels at 1080p.
    #[serde(default)]
    pub background: Option<(Rgba, f64)>,
    #[serde(default)]
    pub tracking: f64,
    #[serde(default = "one")]
    pub line_height: f64,
    #[serde(default)]
    pub align: Align,
    #[serde(default)]
    pub uppercase: bool,
}

fn one() -> f64 {
    1.0
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle {
            font: "SF Pro Display".into(),
            size: 96.0,
            weight: 700,
            italic: false,
            color: Rgba::WHITE,
            stroke: None,
            shadow: None,
            background: None,
            tracking: 0.0,
            line_height: 1.0,
            align: Align::Center,
            uppercase: false,
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAnim {
    #[default]
    None,
    Fade,
    SlideUp,
    SlideDown,
    SlideLeft,
    SlideRight,
    Pop,
    Typewriter,
    WordByWord,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Title {
    pub text: String,
    pub style: TextStyle,
    /// Center of the text block, normalized frame coordinates (0.5, 0.5 is the middle).
    pub position: [f64; 2],
    /// Wrap width as a fraction of frame width.
    #[serde(default = "one")]
    pub max_width: f64,
    #[serde(default)]
    pub anim_in: TextAnim,
    #[serde(default)]
    pub anim_out: TextAnim,
    #[serde(default = "default_anim")]
    pub anim_duration: Time,
}

fn default_anim() -> Time {
    Time::from_millis(400)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ShapeKind {
    Rect { corner_radius: f64 },
    Ellipse,
    Line,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shape {
    pub kind: ShapeKind,
    /// `[x, y, w, h]` normalized. Lines go from (x, y) to (x + w, y + h).
    pub rect: [f64; 4],
    #[serde(default)]
    pub fill: Option<Rgba>,
    /// Color and width in pixels at 1080p.
    #[serde(default)]
    pub stroke: Option<(Rgba, f64)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub start: Time,
    pub end: Time,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cue {
    pub id: CueId,
    pub start: Time,
    pub end: Time,
    pub text: String,
    /// Word timings for karaoke-style highlight. Optional.
    #[serde(default)]
    pub words: Vec<Word>,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptionLook {
    /// Plain subtitle line.
    #[default]
    Subtitle,
    /// Big centered words, current word highlighted (social style).
    Highlight,
    /// One word at a time.
    WordPop,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaptionTrack {
    pub id: CaptionTrackId,
    pub name: String,
    pub language: String,
    pub style: TextStyle,
    #[serde(default)]
    pub look: CaptionLook,
    /// Highlight color for the current word.
    #[serde(default)]
    pub highlight: Option<Rgba>,
    /// Center of the caption block, normalized.
    pub position: [f64; 2],
    pub cues: Vec<Cue>,
    /// Drawn into the picture (export and preview). Off = sidecar SRT only.
    #[serde(default = "yes")]
    pub burn_in: bool,
    #[serde(default = "yes")]
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Angle {
    pub name: String,
    pub media: MediaId,
    /// Angle source time = multicam time + offset (found by audio sync).
    pub offset: Time,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Multicam {
    pub id: MulticamId,
    pub name: String,
    pub angles: Vec<Angle>,
    pub duration: Time,
}
