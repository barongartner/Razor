//! What to draw and what to play. The renderer asks `resolve_frame` for one instant and gets a
//! flat list of layers (bottom first) with every parameter already evaluated. The audio engine
//! asks `resolve_audio` for a time range and gets the clips that sound in it. Preview, export
//! and the Ask AI `look` tool all go through here, so they always agree.

use crate::ids::*;
use crate::project::Project;
use crate::sequence::*;
use crate::time::{Rate, Time, TimeRange};
use crate::value::{Param, Rgba, Value};
use serde::Serialize;
use std::collections::BTreeMap;

mod reuse;
pub use reuse::resolve_frame_into;

const MAX_NEST_DEPTH: u32 = 8;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ResolvedEffect {
    pub id: EffectId,
    pub kind: String,
    pub params: BTreeMap<String, Value>,
    pub mask: Option<ResolvedMask>,
}

impl ResolvedEffect {
    pub fn f(&self, name: &str) -> f64 {
        self.params.get(name).map(|v| v.f()).unwrap_or(0.0)
    }
    pub fn v2(&self, name: &str) -> [f64; 2] {
        self.params.get(name).map(|v| v.as_vec2()).unwrap_or([0.0, 0.0])
    }
    pub fn b(&self, name: &str) -> bool {
        self.params.get(name).map(|v| v.as_bool()).unwrap_or(false)
    }
    pub fn s(&self, name: &str) -> &str {
        self.params.get(name).map(|v| v.as_str()).unwrap_or("")
    }
    pub fn color(&self, name: &str) -> Rgba {
        self.params.get(name).map(|v| v.as_color()).unwrap_or(Rgba::BLACK)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ResolvedMaskShape {
    pub kind: MaskKind,
    pub rect: [f64; 4],
    pub points: Vec<[f64; 2]>,
    pub feather: f64,
    pub expansion: f64,
    pub opacity: f64,
    pub invert: bool,
    pub mode: MaskMode,
    /// Tracker offset at this frame, already added to rect/points.
    pub matte: Option<(String, Time)>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ResolvedMask {
    pub shapes: Vec<ResolvedMaskShape>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LayerSource {
    /// A frame of a media file at `time` (source time). `next` is the following source time
    /// when frame blending is on.
    Media { media: MediaId, time: Time, blend: FrameBlend, rate: f64 },
    Nested { graph: Box<FrameGraph> },
    Title { title: Title, local: Time, duration: Time },
    Shape { shape: Shape },
    Generator { effect: ResolvedEffect },
    /// Applies `effects` to the composite of everything below.
    Adjustment,
    /// Two layers mixed by a transition. Either side can be missing (fade from/to black).
    Transition {
        kind: String,
        progress: f64,
        params: BTreeMap<String, Value>,
        from: Option<Box<Layer>>,
        to: Option<Box<Layer>>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Layer {
    pub item: ItemId,
    pub track: TrackId,
    /// Item-local time.
    pub local: Time,
    pub duration: Time,
    pub source: LayerSource,
    /// In stack order; the intrinsic transform and opacity come first.
    pub effects: Vec<ResolvedEffect>,
}

impl Layer {
    pub fn effect(&self, kind: &str) -> Option<&ResolvedEffect> {
        self.effects.iter().find(|e| e.kind == kind)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CaptionDraw {
    pub track: CaptionTrackId,
    pub style: TextStyle,
    pub look: CaptionLook,
    pub highlight: Option<Rgba>,
    pub position: [f64; 2],
    pub text: String,
    /// Word and whether it has been spoken yet at this instant.
    pub words: Vec<(String, bool)>,
    /// 0..1 through the cue.
    pub progress: f64,
    /// Time since the word being spoken started (the last word in `words` marked spoken).
    /// Drives the word pop animation. None without word timings or before the first word.
    pub current_word_age: Option<Time>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FrameGraph {
    pub width: u32,
    pub height: u32,
    pub rate: Rate,
    pub time: Time,
    pub background: Rgba,
    /// Bottom first.
    pub layers: Vec<Layer>,
    pub captions: Vec<CaptionDraw>,
}

fn resolve_effects(effects: &[EffectInstance], local: Time) -> Vec<ResolvedEffect> {
    effects.iter().filter(|e| e.enabled).map(|e| resolve_effect(e, local)).collect()
}

pub fn resolve_effect(e: &EffectInstance, local: Time) -> ResolvedEffect {
    ResolvedEffect {
        id: e.id,
        kind: e.kind.clone(),
        params: e.params.iter().map(|(k, p)| (k.clone(), p.eval(local))).collect(),
        mask: e.mask.as_ref().map(|m| resolve_mask(m, local)),
    }
}

fn resolve_mask(m: &Mask, local: Time) -> ResolvedMask {
    ResolvedMask {
        shapes: m
            .shapes
            .iter()
            .map(|s| {
                let off = s
                    .track
                    .iter()
                    .rev()
                    .find(|(t, _)| *t <= local)
                    .map(|(_, o)| *o)
                    .unwrap_or([0.0, 0.0]);
                let mut rect = match s.rect.eval(local) {
                    Value::Points(p) if p.len() >= 2 => [p[0][0], p[0][1], p[1][0], p[1][1]],
                    v => {
                        let a = v.as_vec2();
                        [a[0], a[1], 0.0, 0.0]
                    }
                };
                rect[0] += off[0];
                rect[1] += off[1];
                let points = match s.points.eval(local) {
                    Value::Points(p) => p.into_iter().map(|q| [q[0] + off[0], q[1] + off[1]]).collect(),
                    _ => Vec::new(),
                };
                ResolvedMaskShape {
                    kind: s.kind,
                    rect,
                    points,
                    feather: s.feather.eval(local).f(),
                    expansion: s.expansion.eval(local).f(),
                    opacity: s.opacity.eval(local).f(),
                    invert: s.invert,
                    mode: s.mode,
                    matte: s.matte.clone().map(|p| (p, local)),
                }
            })
            .collect(),
    }
}

/// Build the layer for `item` at absolute sequence time `t`. Works past the item's ends too
/// (transitions read handles).
fn layer_for(p: &Project, item: &Item, track: TrackId, t: Time, frame: Time, depth: u32) -> Option<Layer> {
    let local = t - item.start;
    let source = match &item.kind {
        ItemKind::Media { media, speed, .. } => LayerSource::Media {
            media: *media,
            time: item.frame_source_time(local, frame)?.max(Time::ZERO),
            blend: speed.frame_blend,
            rate: if speed.remap.is_empty() { speed.rate } else { 1.0 },
        },
        ItemKind::Nested { sequence, .. } => {
            if depth >= MAX_NEST_DEPTH {
                return None;
            }
            let g = resolve_frame_depth(p, *sequence, item.frame_source_time(local, frame)?, depth + 1)?;
            LayerSource::Nested { graph: Box::new(g) }
        }
        ItemKind::Multicam { multicam, source_in, angle, .. } => {
            let mc = p.multicam(*multicam)?;
            let a = mc.angles.get(*angle as usize)?;
            let time = *source_in + local + a.offset;
            // An angle whose camera wasn't rolling at this moment shows nothing (not a frozen
            // first or last frame).
            let len = p.media(a.media).map(|m| m.info.duration).unwrap_or(Time::MAX);
            if time < Time::ZERO || time >= len {
                return None;
            }
            LayerSource::Media { media: a.media, time, blend: FrameBlend::Nearest, rate: 1.0 }
        }
        ItemKind::Title(title) => LayerSource::Title { title: title.clone(), local, duration: item.duration },
        ItemKind::Shape(shape) => LayerSource::Shape { shape: shape.clone() },
        ItemKind::Generator(e) => LayerSource::Generator { effect: resolve_effect(e, local) },
        ItemKind::Adjustment => LayerSource::Adjustment,
    };
    Some(Layer { item: item.id, track, local, duration: item.duration, source, effects: resolve_effects(&item.effects, local) })
}

// Lookups on a track's items, which are sorted by start and never overlap (the invariant
// `Project::validate` checks and every op keeps), so a binary search finds what a scan would.

/// The item that starts exactly at `at`.
pub fn item_starting_at(track: &Track, at: Time) -> Option<&Item> {
    let i = track.items.partition_point(|it| it.start < at);
    track.items.get(i).filter(|it| it.start == at)
}

/// The item that ends exactly at `at`.
pub fn item_ending_at(track: &Track, at: Time) -> Option<&Item> {
    let i = track.items.partition_point(|it| it.start < at);
    (i > 0).then(|| &track.items[i - 1]).filter(|it| it.end() == at)
}

/// `Track::transition_range` without scanning the items.
pub fn transition_span(track: &Track, x: &Transition) -> TimeRange {
    let from = item_ending_at(track, x.at).is_some();
    let to = item_starting_at(track, x.at).is_some();
    match (from, to) {
        (false, true) => TimeRange::at(x.at, x.duration),
        (true, false) => TimeRange::at(x.at - x.duration, x.duration),
        _ => x.range(),
    }
}

/// The first transition (in track order) playing at `t`, with its range.
pub fn transition_at(track: &Track, t: Time) -> Option<(&Transition, TimeRange)> {
    track.transitions.iter().find_map(|x| {
        // A transition's range always lies within `at` plus or minus its length; skip the
        // rest without touching the items.
        if x.duration > Time::ZERO && (t < x.at - x.duration || t >= x.at + x.duration) {
            return None;
        }
        let r = transition_span(track, x);
        r.contains(t).then_some((x, r))
    })
}

/// What one video track shows at an instant.
pub(crate) enum Pick<'a> {
    Nothing,
    /// An enabled item.
    Item(&'a Item),
    /// A transition with at least one enabled side. `main` is `to`, else `from`.
    Transition { x: &'a Transition, range: TimeRange, from: Option<&'a Item>, to: Option<&'a Item>, main: &'a Item },
}

pub(crate) fn pick(track: &Track, t: Time) -> Pick<'_> {
    if let Some((x, range)) = transition_at(track, t) {
        let from = item_ending_at(track, x.at).filter(|i| i.enabled);
        let to = item_starting_at(track, x.at).filter(|i| i.enabled);
        if let Some(main) = to.or(from) {
            return Pick::Transition { x, range, from, to, main };
        }
    }
    match track.item_at(t) {
        Some(i) if track.items[i].enabled => Pick::Item(&track.items[i]),
        _ => Pick::Nothing,
    }
}

/// The cue showing at `t`. Cues are sorted and never overlap (`Project::validate`), so the
/// only candidate is the last one starting at or before `t`.
pub fn cue_at(c: &CaptionTrack, t: Time) -> Option<&Cue> {
    let i = c.cues.partition_point(|q| q.start <= t);
    (i > 0).then(|| &c.cues[i - 1]).filter(|q| t >= q.start && t < q.end)
}

pub fn resolve_frame(p: &Project, seq: SequenceId, t: Time) -> Option<FrameGraph> {
    resolve_frame_depth(p, seq, t, 0)
}

fn resolve_frame_depth(p: &Project, seq: SequenceId, t: Time, depth: u32) -> Option<FrameGraph> {
    let s = p.sequence(seq)?;
    let mut layers = Vec::new();
    let frame = s.settings.rate.frame_duration();
    for track in &s.video_tracks {
        if track.hidden {
            continue;
        }
        match pick(track, t) {
            Pick::Nothing => {}
            Pick::Item(item) => {
                if let Some(l) = layer_for(p, item, track.id, t, frame, depth) {
                    layers.push(l);
                }
            }
            Pick::Transition { x, range: r, from, to, main } => {
                let progress = ((t - r.start).0 as f64 / r.duration().0.max(1) as f64).clamp(0.0, 1.0);
                let from_l = from.and_then(|i| layer_for(p, i, track.id, t, frame, depth)).map(Box::new);
                let to_l = to.and_then(|i| layer_for(p, i, track.id, t, frame, depth)).map(Box::new);
                layers.push(Layer {
                    item: main.id,
                    track: track.id,
                    local: t - main.start,
                    duration: main.duration,
                    source: LayerSource::Transition {
                        kind: x.kind.clone(),
                        progress,
                        params: x.params.iter().map(|(k, v)| (k.clone(), v.eval(t - r.start))).collect(),
                        from: from_l,
                        to: to_l,
                    },
                    effects: Vec::new(),
                });
            }
        }
    }
    let mut captions = Vec::new();
    for c in &s.captions {
        if !c.enabled || !c.burn_in {
            continue;
        }
        if let Some(q) = cue_at(c, t) {
            captions.push(CaptionDraw {
                track: c.id,
                style: c.style.clone(),
                look: c.look,
                highlight: c.highlight,
                position: c.position,
                text: q.text.clone(),
                words: q.words.iter().map(|w| (w.text.clone(), w.start <= t)).collect(),
                progress: (t - q.start).0 as f64 / (q.end - q.start).0.max(1) as f64,
                current_word_age: q.words.iter().rev().find(|w| w.start <= t).map(|w| t - w.start),
            });
        }
    }
    Some(FrameGraph {
        width: s.settings.width,
        height: s.settings.height,
        rate: s.settings.rate,
        time: t,
        background: s.settings.background,
        layers,
        captions,
    })
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AudioSource {
    Media { media: MediaId, stream: u32 },
    /// A nested sequence's mixed output.
    Nested { sequence: SequenceId },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AudioSegment {
    pub track: TrackId,
    pub item: ItemId,
    pub start: Time,
    pub duration: Time,
    pub source: AudioSource,
    /// Source time at item-local 0 (multicam offsets already applied).
    pub source_in: Time,
    pub speed: Speed,
    /// Unevaluated: the audio engine evaluates params per block (volume keyframes, pan).
    pub effects: Vec<EffectInstance>,
}

impl AudioSegment {
    pub fn source_time(&self, local: Time) -> Time {
        self.speed.map(self.source_in, local, self.duration)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AudioTrackMix {
    pub track: TrackId,
    pub volume_db: f32,
    pub pan: f32,
    pub muted: bool,
    pub solo: bool,
    pub effects: Vec<EffectInstance>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AudioFade {
    pub track: TrackId,
    pub kind: String,
    pub range: TimeRange,
    pub from: Option<ItemId>,
    pub to: Option<ItemId>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AudioGraph {
    pub sample_rate: u32,
    pub channels: u16,
    pub segments: Vec<AudioSegment>,
    pub tracks: Vec<AudioTrackMix>,
    pub fades: Vec<AudioFade>,
    pub master_effects: Vec<EffectInstance>,
    pub master_volume_db: f32,
}

/// Everything that sounds in `range`. Segments extend into handles when a crossfade needs them.
pub fn resolve_audio(p: &Project, seq: SequenceId, range: TimeRange) -> Option<AudioGraph> {
    let s = p.sequence(seq)?;
    let mut segments = Vec::new();
    let mut fades = Vec::new();
    for track in &s.audio_tracks {
        for x in &track.transitions {
            // A transition's range always lies within `at` plus or minus its length.
            if !TimeRange::new(x.at - x.duration, x.at + x.duration).overlaps(range) && x.duration > Time::ZERO {
                continue;
            }
            let r = transition_span(track, x);
            if r.overlaps(range) {
                fades.push(AudioFade {
                    track: track.id,
                    kind: x.kind.clone(),
                    range: r,
                    from: item_ending_at(track, x.at).map(|i| i.id),
                    to: item_starting_at(track, x.at).map(|i| i.id),
                });
            }
        }
        for item in &track.items {
            if !item.enabled {
                continue;
            }
            let mut r = item.range();
            for f in fades.iter().filter(|f| f.track == track.id) {
                if f.from == Some(item.id) {
                    r.end = r.end.max(f.range.end);
                }
                if f.to == Some(item.id) {
                    r.start = r.start.min(f.range.start);
                }
            }
            if !r.overlaps(range) {
                continue;
            }
            let (source, source_in, speed) = match &item.kind {
                ItemKind::Media { media, source_in, speed, stream: Stream::Audio { index } } => {
                    (AudioSource::Media { media: *media, stream: *index }, *source_in, speed.clone())
                }
                ItemKind::Nested { sequence, source_in, speed } => (AudioSource::Nested { sequence: *sequence }, *source_in, speed.clone()),
                ItemKind::Multicam { multicam, source_in, angle, audio_angle } => {
                    let Some(mc) = p.multicam(*multicam) else { continue };
                    let Some(a) = mc.angles.get(audio_angle.unwrap_or(*angle) as usize) else { continue };
                    let stream = p.media(a.media).and_then(|m| m.info.audio.first()).map(|a| a.stream_index).unwrap_or(0);
                    (AudioSource::Media { media: a.media, stream }, *source_in + a.offset, Speed::default())
                }
                _ => continue,
            };
            segments.push(AudioSegment {
                track: track.id,
                item: item.id,
                start: item.start,
                duration: item.duration,
                source,
                source_in,
                speed,
                effects: item.effects.clone(),
            });
        }
    }
    Some(AudioGraph {
        sample_rate: s.settings.sample_rate,
        channels: s.settings.channels,
        segments,
        tracks: s
            .audio_tracks
            .iter()
            .map(|t| AudioTrackMix {
                track: t.id,
                volume_db: t.volume_db,
                pan: t.pan,
                muted: t.muted,
                solo: t.solo,
                effects: t.effects.clone(),
            })
            .collect(),
        fades,
        master_effects: s.master_effects.clone(),
        master_volume_db: s.master_volume_db,
    })
}
