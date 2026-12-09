//! FCPXML 1.10 (Final Cut Pro 10.6 and later, DaVinci Resolve 18 and later read it). Every
//! document Razor writes validates against Apple's FCPXML 1.10 DTD (the `outside_validators`
//! test checks it with xmllint).
//!
//! Export: formats, assets with `media-rep` file URLs, a project whose spine holds V1 (gaps
//! fill the holes and run to the end of the longest track), V1 transitions (the A1 crossfade
//! under a dissolve rides in it as `filter-audio`), connected clips for V2 and up (positive
//! lanes) and for audio that isn't V1's own (negative lanes), connected storylines for tracks
//! with transitions (dissolves and fades on V2+, audio-only crossfades on audio tracks),
//! markers, chapter markers and to-dos, speed and reverse through `timeMap`, titles as Basic
//! Titles with their text and style, position, scale, rotation, crop, opacity and volume as
//! FCP adjustments with their keyframes (`keyframeAnimation`), color mattes as FCP's Custom
//! solid, other Razor generators, shapes and adjustment layers as `video` on Razor effects,
//! captions as anchored `caption` elements (role `iTT?captionFormat=ITT.<language>`), multicam
//! clips as `mc-clip` on a `multicam` media (one `mc-angle` per camera), and nested sequences
//! as `ref-clip` compound clips holding every track. Element order follows the 1.10 DTD.
//!
//! What FCPXML has no place for rides in `<metadata><md key="com.razor.clip">` (JSON) on the
//! clip (a `razor` param on generator `video` elements, which have no metadata) and
//! `com.razor.sequence` on the sequence: clip labels, marker colors (no FCPXML version has
//! one), effects other than transform, opacity and volume, Hold and Bezier keyframe easing,
//! Razor's whole title (animation, background, wrap width), and caption track names, styles,
//! looks and word timings. Each is only used on import when it still matches what FCP left
//! (a title whose text was edited in FCP keeps FCP's text, easing only applies when the key
//! count matches), so edits made in Final Cut Pro win.
//!
//! Import reads the same things back from FCP, Resolve and Razor files, plus `clip`,
//! `sync-clip`, `video`/`audio`, `ref-clip` compound clips (as nested sequences), titles from
//! any Motion template (their text and style, as Razor titles), auditions (active pick),
//! multicam angles (their first clip) and connected storylines.
//!
//! Units: FCP positions are percent of the frame height from the center, y up; Razor's are
//! normalized from the top left. Rotation is counterclockwise in FCP and the other way in
//! Razor. Keyframe times are the element's local time (the same space as its `start`).
//! Easing: Razor Linear, EaseIn, EaseOut and EaseInOut are FCP's `linear`, `easeIn`,
//! `easeOut` and `ease`.

use crate::fileurl::{file_name, path_to_url, url_to_path};
use crate::model::*;
use crate::timecode::{can_drop, frame_duration, parse_rational, rate_from_frame_duration, rational};
use crate::xml::{escape_text, parse, Element, XmlWriter};
use anyhow::{anyhow, bail, Result};
use razor_core::*;
use std::collections::HashMap;

pub const CROSS_DISSOLVE_UID: &str = "FxPlug:4731E73A-8DAC-4113-9A30-AE85B1761265";
pub const BASIC_TITLE_UID: &str = ".../Titles.localized/Bumper:Opener.localized/Basic Title.localized/Basic Title.moti";
/// Local start FCP gives gaps and titles (one hour).
const GENERATOR_START: Time = Time(3600 * FLICKS_PER_SECOND);

#[derive(Clone, Debug)]
pub struct FcpxmlOptions {
    /// Written in `<fcpxml version>`. 1.10 is the newest version DaVinci Resolve 18+ and every
    /// Final Cut Pro since 10.6 read.
    pub version: String,
    /// Event the project lands in when Final Cut Pro imports it.
    pub event_name: String,
}

impl Default for FcpxmlOptions {
    fn default() -> Self {
        FcpxmlOptions { version: "1.10".into(), event_name: "Razor".into() }
    }
}

fn format_name(w: u32, h: u32, rate: Option<Rate>) -> Option<String> {
    let Some(r) = rate else { return Some("FFVideoFormatRateUndefined".into()) };
    let suffix = match (r.num, r.den) {
        (24000, 1001) => "2398",
        (24, 1) => "24",
        (25, 1) => "25",
        (30000, 1001) => "2997",
        (30, 1) => "30",
        (50, 1) => "50",
        (60000, 1001) => "5994",
        (60, 1) => "60",
        _ => return None,
    };
    let size = match (w, h) {
        (1920, 1080) => "1080p".to_string(),
        (1280, 720) => "720p".to_string(),
        (3840, 2160) | (4096, 2160) => format!("{w}x{h}p"),
        _ => return None,
    };
    Some(format!("FFVideoFormat{size}{suffix}"))
}

/// Size and rate from a standard FCP format name (`FFVideoFormat1080p2997`), for documents
/// that give only the name.
pub fn parse_format_name(name: &str) -> Option<(u32, u32, Option<Rate>)> {
    let rest = name.strip_prefix("FFVideoFormat")?;
    if rest == "RateUndefined" {
        return None;
    }
    let (size, rate) = rest.rsplit_once(['p', 'i'])?;
    let (w, h) = match size {
        "1080" => (1920, 1080),
        "720" => (1280, 720),
        "480" => (720, 480),
        "576" => (720, 576),
        s => {
            let (w, h) = s.split_once('x')?;
            (w.parse().ok()?, h.parse().ok()?)
        }
    };
    let r = match rate {
        "2398" => Some(Rate::FPS_23_976),
        "24" => Some(Rate::FPS_24),
        "25" => Some(Rate::FPS_25),
        "2997" => Some(Rate::FPS_29_97),
        "30" => Some(Rate::FPS_30),
        "50" => Some(Rate::FPS_50),
        "5994" => Some(Rate::FPS_59_94),
        "60" => Some(Rate::FPS_60),
        _ => None,
    };
    Some((w, h, r))
}

fn f6(v: f64) -> String {
    let s = format!("{:.6}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if s == "-0" { "0".into() } else { s }
}

/// Positions in FCP units need more digits than 6 to come back to the same normalized value.
fn f10(v: f64) -> String {
    let s = format!("{:.10}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if s == "-0" { "0".into() } else { s }
}

fn color_attr(c: Rgba) -> String {
    format!("{} {} {} {}", f6(c.r as f64), f6(c.g as f64), f6(c.b as f64), f6(c.a as f64))
}

fn parse_color(s: &str) -> Option<Rgba> {
    let v: Vec<f32> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    match v.len() {
        3 => Some(Rgba::rgb(v[0], v[1], v[2])),
        4 => Some(Rgba { r: v[0], g: v[1], b: v[2], a: v[3] }),
        _ => None,
    }
}

/// Razor normalized position to FCP's percent-of-height offset (y up).
fn to_fcp_pos(p: [f64; 2], w: u32, h: u32) -> [f64; 2] {
    let aspect = w as f64 / h.max(1) as f64;
    [(p[0] - 0.5) * aspect * 100.0, (0.5 - p[1]) * 100.0]
}

fn from_fcp_pos(p: [f64; 2], w: u32, h: u32) -> [f64; 2] {
    let aspect = w as f64 / h.max(1) as f64;
    // Rounded to 1e-10 of the frame (far below a pixel) so Razor's own values come back exact.
    let r = |v: f64| (v * 1e10).round() / 1e10;
    [r(0.5 + p[0] / 100.0 / aspect), r(0.5 - p[1] / 100.0)]
}

fn pair(s: &str) -> Option<[f64; 2]> {
    let v: Vec<f64> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    (v.len() == 2).then(|| [v[0], v[1]])
}

/// The FCP solid color generator ("Custom" under Solids) and its color parameter, as Final Cut
/// Pro writes them.
pub const SOLID_UID: &str = ".../Generators.localized/Solids.localized/Custom.localized/Custom.motn";
const SOLID_COLOR_KEY: &str = "9999/10008/10006/2/1/1";
/// Final Cut Pro's audio crossfade (the audio half of a transition).
pub const AUDIO_CROSSFADE_UID: &str = "FFAudioTransition";
/// Effects for Razor items Final Cut Pro has no match for. FCP shows them as missing effects;
/// Razor reads them back.
const RAZOR_SHAPE_UID: &str = "razor.shape";
const RAZOR_ADJUSTMENT_UID: &str = "razor.adjustment";
/// `md` key of the Razor extras on a clip, and on the sequence.
pub const MD_CLIP: &str = "com.razor.clip";
pub const MD_SEQUENCE: &str = "com.razor.sequence";

fn interp_attrs(i: Interp) -> (&'static str, &'static str, bool) {
    match i {
        Interp::Linear => ("linear", "linear", true),
        Interp::EaseIn => ("easeIn", "smooth", true),
        Interp::EaseOut => ("easeOut", "smooth", true),
        Interp::EaseInOut => ("ease", "smooth", true),
        Interp::Hold | Interp::Bezier { .. } => ("linear", "linear", false),
    }
}

pub(crate) fn interp_from(s: Option<&str>) -> Interp {
    match s {
        Some("easeIn") => Interp::EaseIn,
        Some("easeOut") => Interp::EaseOut,
        Some("ease") => Interp::EaseInOut,
        _ => Interp::Linear,
    }
}

/// Exact Razor interpolation of every look key, when FCP's own can't say it.
fn interp_json(k: &XKeys) -> Option<serde_json::Value> {
    let odd = |v: Vec<Interp>| v.iter().any(|i| !interp_attrs(*i).2);
    let all = [
        ("opacity", k.opacity.iter().map(|x| x.interp).collect::<Vec<_>>()),
        ("position", k.position.iter().map(|x| x.interp).collect()),
        ("scale", k.scale.iter().map(|x| x.interp).collect()),
        ("rotation", k.rotation.iter().map(|x| x.interp).collect()),
        ("volume_db", k.volume_db.iter().map(|x| x.interp).collect()),
    ];
    if !all.iter().any(|(_, v)| odd(v.clone())) {
        return None;
    }
    let mut m = serde_json::Map::new();
    for (n, v) in all {
        m.insert(n.into(), serde_json::to_value(v).unwrap());
    }
    Some(serde_json::Value::Object(m))
}

const LOOK_KINDS: &[&str] = &["razor.transform", "razor.opacity", "razor.volume", "razor.pan"];

fn label_str(l: Label) -> serde_json::Value {
    serde_json::to_value(l).unwrap()
}

/// One connected thing hanging off a storyline element.
#[derive(Clone)]
enum Anchored<'a> {
    Clip(i32, &'a XClip),
    /// A storyline of touching clips joined by transitions.
    Story(i32, Vec<&'a XClip>, Vec<XTransition>, bool),
    /// Caption track index and cue.
    Caption(i32, usize, &'a Cue),
}

impl Anchored<'_> {
    fn start(&self) -> Time {
        match self {
            Anchored::Clip(_, c) => c.start,
            Anchored::Story(_, cs, ..) => cs[0].start,
            Anchored::Caption(_, _, q) => q.start,
        }
    }
}

struct Writer<'a> {
    /// The top timeline: media, compounds, multicams.
    tl: &'a Timeline,
    /// Size and rate of the timeline being written (the top one or a compound).
    frame: (u32, u32),
    rate: Rate,
    captions: &'a [CaptionTrack],
    w: XmlWriter,
    asset_ids: Vec<String>,
    format_ids: HashMap<(u32, u32, Option<Rate>), String>,
    title_effect: Option<String>,
    dissolve_effect: Option<String>,
    xfade_effect: Option<String>,
    gen_effects: HashMap<String, String>,
    compound_ids: Vec<String>,
    multicam_ids: Vec<String>,
    next_style: u32,
    next_id: u32,
    /// Writing the clips of an audio storyline (they have no lane of their own).
    in_audio_story: bool,
    warnings: Vec<String>,
}

enum El<'a> {
    Clip(&'a XClip, Option<&'a XClip>),
    Gap,
}

struct SpineEl<'a> {
    offset: Time,
    duration: Time,
    /// Local time of the element's first frame.
    start: Time,
    el: El<'a>,
    anchored: Vec<Anchored<'a>>,
    markers: Vec<XMarker>,
}

/// Everything in the document, compounds included.
fn all_parts(tl: &Timeline) -> Vec<&Timeline> {
    std::iter::once(tl).chain(tl.compounds.iter()).collect()
}

fn same_inner(a: &XContent, b: &XContent) -> bool {
    match (a, b) {
        (XContent::Nested { seq: s1, source_in: i1 }, XContent::Nested { seq: s2, source_in: i2 }) => s1 == s2 && i1 == i2,
        (XContent::Multicam { mc: m1, source_in: i1, .. }, XContent::Multicam { mc: m2, source_in: i2, .. }) => m1 == m2 && i1 == i2,
        _ => false,
    }
}

impl<'a> Writer<'a> {
    fn warn(&mut self, s: impl Into<String>) {
        let s = s.into();
        if !self.warnings.contains(&s) {
            self.warnings.push(s);
        }
    }

    fn id(&mut self) -> String {
        self.next_id += 1;
        format!("r{}", self.next_id)
    }

    fn media_format_key(&self, m: &XMedia) -> (u32, u32, Option<Rate>) {
        let (w, h) = m.size.unwrap_or((self.tl.width, self.tl.height));
        (w, h, if m.is_still() { None } else { Some(m.rate.unwrap_or(self.tl.rate)) })
    }

    fn effect(&mut self, name: &str, uid: &str) -> String {
        let i = self.id();
        self.w.empty("effect", &[("id", &i), ("name", name), ("uid", uid)]);
        i
    }

    fn resources(&mut self) {
        let tl = self.tl;
        self.w.open("resources", &[]);
        let mut fmts: Vec<((u32, u32, Option<Rate>), String)> = Vec::new();
        for p in all_parts(tl) {
            let key = (p.width, p.height, Some(p.rate));
            if !self.format_ids.contains_key(&key) {
                let i = self.id();
                self.format_ids.insert(key, i.clone());
                fmts.push((key, i));
            }
        }
        for m in &tl.media {
            if !m.has_video {
                continue;
            }
            let key = self.media_format_key(m);
            if !self.format_ids.contains_key(&key) {
                let i = self.id();
                self.format_ids.insert(key, i.clone());
                fmts.push((key, i));
            }
        }
        for ((w, h, r), fid) in &fmts {
            let mut a: Vec<(&str, String)> = vec![("id", fid.clone())];
            if let Some(n) = format_name(*w, *h, *r) {
                a.push(("name", n));
            }
            if let Some(r) = r {
                a.push(("frameDuration", frame_duration(*r)));
            }
            a.push(("width", w.to_string()));
            a.push(("height", h.to_string()));
            a.push(("colorSpace", "1-1-1 (Rec. 709)".into()));
            let refs: Vec<(&str, &str)> = a.iter().map(|(k, v)| (*k, v.as_str())).collect();
            self.w.empty("format", &refs);
        }
        // How long each file is, for media whose length isn't known.
        let mut used = vec![Time::ZERO; tl.media.len()];
        for c in all_parts(tl).into_iter().flat_map(|p| p.clips()) {
            if let (Some(m), Some((_, hi))) = (c.media(), c.source_extent()) {
                used[m] = used[m].max(hi + Time::from_secs(1.0));
            }
        }
        for mc in &tl.multicams {
            for a in &mc.angles {
                used[a.media] = used[a.media].max(mc.duration + a.offset);
            }
        }
        for (i, m) in tl.media.iter().enumerate() {
            let aid = self.id();
            let mut a: Vec<(&str, String)> = vec![("id", aid.clone()), ("name", crate::fileurl::file_stem(&m.name).to_string())];
            a.push(("start", rational(m.start_tc)));
            // Whole frames of the file's own rate (FCP wants frame-aligned times).
            let dur = if m.is_still() { Time::ZERO } else { m.duration.unwrap_or(used[i]).floor_frame(m.rate.unwrap_or(tl.rate)) };
            a.push(("duration", rational(dur)));
            a.push(("hasVideo", if m.has_video { "1" } else { "0" }.into()));
            if m.has_video {
                let key = self.media_format_key(m);
                a.push(("format", self.format_ids[&key].clone()));
                a.push(("videoSources", "1".into()));
            }
            a.push(("hasAudio", if m.has_audio() { "1" } else { "0" }.into()));
            if m.has_audio() {
                a.push(("audioSources", m.audio_streams.max(1).to_string()));
                a.push(("audioChannels", m.audio_channels.to_string()));
                a.push(("audioRate", m.audio_rate.to_string()));
            }
            let refs: Vec<(&str, &str)> = a.iter().map(|(k, v)| (*k, v.as_str())).collect();
            self.w.open("asset", &refs);
            let url = path_to_url(&m.path);
            self.w.empty("media-rep", &[("kind", "original-media"), ("src", &url)]);
            self.w.close();
            self.asset_ids.push(aid);
        }
        // Effects for what the document uses.
        let parts = all_parts(tl);
        let clips: Vec<&XClip> = parts.iter().flat_map(|p| p.clips()).collect();
        if clips.iter().any(|c| matches!(c.content, XContent::Title(_))) {
            self.title_effect = Some(self.effect("Basic Title", BASIC_TITLE_UID));
        }
        if parts.iter().any(|p| p.video.iter().any(|t| !t.transitions.is_empty())) {
            self.dissolve_effect = Some(self.effect("Cross Dissolve", CROSS_DISSOLVE_UID));
        }
        if parts.iter().any(|p| p.audio.iter().any(|t| !t.transitions.is_empty())) {
            self.xfade_effect = Some(self.effect("Audio Crossfade", AUDIO_CROSSFADE_UID));
        }
        for c in &clips {
            let (name, uid) = match &c.content {
                XContent::Solid(_) => ("Custom".to_string(), SOLID_UID.to_string()),
                XContent::Generator(e) => (registry::get(&e.kind).map(|d| d.name.to_string()).unwrap_or_else(|| e.kind.clone()), e.kind.clone()),
                XContent::Shape(_) => ("Razor Shape".into(), RAZOR_SHAPE_UID.into()),
                XContent::Adjustment => ("Razor Adjustment Layer".into(), RAZOR_ADJUSTMENT_UID.into()),
                _ => continue,
            };
            if !self.gen_effects.contains_key(&uid) {
                let i = self.effect(&name, &uid);
                self.gen_effects.insert(uid, i);
            }
        }
        // Multicams: one angle per camera, its file placed so angle time lines up.
        let seq_fmt = self.format_ids[&(tl.width, tl.height, Some(tl.rate))].clone();
        for (mi, mc) in tl.multicams.iter().enumerate() {
            let id = self.id();
            self.multicam_ids.push(id.clone());
            self.w.open("media", &[("id", &id), ("name", &mc.name)]);
            let d = rational(mc.duration);
            self.w.open("multicam", &[("format", &seq_fmt), ("duration", &d), ("tcStart", "0s"), ("tcFormat", if can_drop(tl.rate) { "DF" } else { "NDF" })]);
            for (ai, a) in mc.angles.iter().enumerate() {
                let aid = format!("razor-mc{}-angle{}", mi + 1, ai + 1);
                self.w.open("mc-angle", &[("name", &a.name), ("angleID", &aid)]);
                let m = &tl.media[a.media];
                let (off, src) = if a.offset >= Time::ZERO { (Time::ZERO, a.offset) } else { (-a.offset, Time::ZERO) };
                let len = (mc.duration - off).min(m.duration.filter(|d| *d < Time::MAX).map(|d| d - src).unwrap_or(mc.duration));
                if off > Time::ZERO {
                    let o = rational(off);
                    self.w.empty("gap", &[("name", "Gap"), ("offset", "0s"), ("start", &rational(GENERATOR_START)), ("duration", &o)]);
                }
                let (o, s, l) = (rational(off), rational(src + m.start_tc), rational(len.max(Time::ZERO)));
                let mut at: Vec<(&str, String)> = vec![("ref", self.asset_ids[a.media].clone()), ("offset", o), ("name", a.name.clone()), ("start", s), ("duration", l)];
                if m.has_video {
                    at.push(("format", self.format_ids[&self.media_format_key(m)].clone()));
                }
                let refs: Vec<(&str, &str)> = at.iter().map(|(k, v)| (*k, v.as_str())).collect();
                self.w.empty("asset-clip", &refs);
                self.w.close();
            }
            self.w.close();
            self.w.close();
        }
        // Compound clips (nested sequences), inner ones first.
        for (i, c) in tl.compounds.iter().enumerate() {
            let id = self.id();
            self.compound_ids.push(id.clone());
            let _ = i;
            self.w.open("media", &[("id", &id), ("name", &c.name)]);
            self.sequence(c);
            self.w.close();
        }
        self.w.close();
    }

    /// `<sequence>` with its spine for the top timeline or a compound.
    fn sequence(&mut self, part: &'a Timeline) {
        let fid = self.format_ids[&(part.width, part.height, Some(part.rate))].clone();
        let dur = rational(part.end());
        let tcf = if can_drop(part.rate) { "DF" } else { "NDF" };
        let layout = match part.channels {
            1 => "mono",
            2 => "stereo",
            _ => "surround",
        };
        let ar = match part.sample_rate {
            32000 => "32k",
            44100 => "44.1k",
            88200 => "88.2k",
            96000 => "96k",
            176400 => "176.4k",
            192000 => "192k",
            _ => "48k",
        };
        self.w.open("sequence", &[("format", &fid), ("duration", &dur), ("tcStart", "0s"), ("tcFormat", tcf), ("audioLayout", layout), ("audioRate", ar)]);
        let (frame, rate, caps) = (self.frame, self.rate, self.captions);
        self.frame = (part.width, part.height);
        self.rate = part.rate;
        self.captions = &part.captions;
        self.spine(part);
        // Caption track settings FCP has no place for.
        if !part.captions.is_empty() {
            let tracks: Vec<serde_json::Value> = part
                .captions
                .iter()
                .map(|c| {
                    serde_json::json!({
                        "role": caption_role(c, 0), "name": c.name, "style": c.style, "look": c.look,
                        "highlight": c.highlight, "position": c.position, "burn_in": c.burn_in, "enabled": c.enabled,
                        "words": c.cues.iter().map(|q| &q.words).collect::<Vec<_>>(),
                    })
                })
                .collect();
            let v = serde_json::json!({ "captions": tracks }).to_string();
            self.w.open("metadata", &[]);
            self.w.empty("md", &[("key", MD_SEQUENCE), ("value", &v)]);
            self.w.close();
        }
        self.frame = frame;
        self.rate = rate;
        self.captions = caps;
        self.w.close();
    }

    fn markers(&mut self, ms: &[XMarker], local_zero: Time) {
        let one = self.rate.frame_duration();
        for m in ms {
            let start = rational(local_zero + m.time);
            let dur = rational(if m.duration > Time::ZERO { m.duration } else { one });
            let mut a: Vec<(&str, String)> = vec![("start", start), ("duration", dur), ("value", m.name.clone())];
            let name = match m.kind {
                MarkerKind::Chapter => "chapter-marker",
                MarkerKind::Todo => {
                    a.push(("completed", "0".into()));
                    "marker"
                }
                _ => "marker",
            };
            if !m.note.is_empty() {
                a.push(("note", m.note.clone()));
            }
            if m.kind == MarkerKind::Chapter {
                a.push(("posterOffset", "0s".into()));
            }
            let refs: Vec<(&str, &str)> = a.iter().map(|(k, v)| (*k, v.as_str())).collect();
            self.w.empty(name, &refs);
        }
    }

    fn keyframes<T>(&mut self, param: &str, keys: &[XKey<T>], local_zero: Time, value: impl Fn(&T) -> String) {
        self.w.open("param", &[("name", param)]);
        self.w.open("keyframeAnimation", &[]);
        for k in keys {
            let (i, c, _) = interp_attrs(k.interp);
            let (t, v) = (rational(local_zero + k.t), value(&k.v));
            self.w.empty("keyframe", &[("time", &t), ("value", &v), ("interp", i), ("curve", c)]);
        }
        self.w.close();
        self.w.close();
    }

    /// Video adjustments. `title_pos` is a title's own text position, added to its transform.
    fn adjustments(&mut self, look: &XLook, title_pos: Option<[f64; 2]>, local_zero: Time) {
        let (w, h) = self.frame;
        if let Some([l, t, r, b]) = look.crop {
            let k = w as f64 / h.max(1) as f64;
            self.w.open("adjust-crop", &[("mode", "trim")]);
            let (l, t, r, b) = (f6(l * k), f6(t), f6(r * k), f6(b));
            self.w.empty("trim-rect", &[("left", &l), ("top", &t), ("right", &r), ("bottom", &b)]);
            self.w.close();
        }
        if let Some(f) = &look.fit {
            let ty = match f.as_str() {
                "fill" => "fill",
                "none" => "none",
                _ => {
                    self.warn("\"stretch\" fit has no FCP match; written as fit");
                    "fit"
                }
            };
            self.w.empty("adjust-conform", &[("type", ty)]);
        }
        let tp = title_pos.map(|p| to_fcp_pos(p, w, h)).unwrap_or([0.0, 0.0]);
        let fcp_pos = |p: &[f64; 2]| {
            let q = to_fcp_pos(*p, w, h);
            [q[0] + tp[0], q[1] + tp[1]]
        };
        let pos = match look.position {
            Some(p) => Some(fcp_pos(&p)),
            None => title_pos.map(|_| tp),
        }
        .filter(|p| *p != [0.0, 0.0]);
        let k = &look.keys;
        let animated = !k.position.is_empty() || !k.scale.is_empty() || !k.rotation.is_empty();
        if pos.is_some() || look.scale.is_some() || look.rotation.is_some() || animated {
            let mut a: Vec<(&str, String)> = Vec::new();
            if let Some(p) = pos.filter(|_| k.position.is_empty()) {
                a.push(("position", format!("{} {}", f10(p[0]), f10(p[1]))));
            }
            if let Some(s) = look.scale.filter(|_| k.scale.is_empty()) {
                a.push(("scale", format!("{} {}", f6(s[0] / 100.0), f6(s[1] / 100.0))));
            }
            if let Some(r) = look.rotation.filter(|_| k.rotation.is_empty()) {
                a.push(("rotation", f6(-r)));
            }
            let refs: Vec<(&str, &str)> = a.iter().map(|(k, v)| (*k, v.as_str())).collect();
            if animated {
                self.w.open("adjust-transform", &refs);
                if !k.position.is_empty() {
                    self.keyframes("position", &k.position.clone(), local_zero, |p| {
                        let q = fcp_pos(p);
                        format!("{} {}", f10(q[0]), f10(q[1]))
                    });
                }
                if !k.scale.is_empty() {
                    self.keyframes("scale", &k.scale.clone(), local_zero, |s| format!("{} {}", f6(s[0] / 100.0), f6(s[1] / 100.0)));
                }
                if !k.rotation.is_empty() {
                    self.keyframes("rotation", &k.rotation.clone(), local_zero, |r| f6(-r));
                }
                self.w.close();
            } else {
                self.w.empty("adjust-transform", &refs);
            }
        }
        if !k.opacity.is_empty() {
            self.w.open("adjust-blend", &[]);
            self.keyframes("amount", &k.opacity.clone(), local_zero, |o| f6(o / 100.0));
            self.w.close();
        } else if let Some(o) = look.opacity {
            self.w.empty("adjust-blend", &[("amount", &f6(o / 100.0))]);
        }
    }

    fn volume(&mut self, look: &XLook, local_zero: Time) {
        if !look.keys.volume_db.is_empty() {
            self.w.open("adjust-volume", &[]);
            self.keyframes("amount", &look.keys.volume_db.clone(), local_zero, |v| format!("{}dB", f6(*v)));
            self.w.close();
        } else if let Some(v) = look.volume_db {
            self.w.empty("adjust-volume", &[("amount", &format!("{}dB", f6(v)))]);
        }
    }

    /// Razor extras for a clip (and its integrated audio): label, marker colors, effects
    /// FCP can't hold, exact keyframe easing, the whole title.
    fn extras(&self, c: &XClip, audio_of: Option<&XClip>, markers: &[XMarker]) -> Option<String> {
        let mut m = serde_json::Map::new();
        if c.label != Label::None {
            m.insert("label".into(), label_str(c.label));
        }
        if !c.markers.is_empty() && markers.len() != c.markers.len() {
            m.insert("clip_markers".into(), serde_json::json!(c.markers.len()));
        }
        if markers.iter().any(|x| x.color != Label::None) {
            m.insert("marker_colors".into(), serde_json::Value::Array(markers.iter().map(|x| label_str(x.color)).collect()));
        }
        let extra = |c: &XClip| -> Vec<EffectInstance> { c.effects.iter().filter(|e| !LOOK_KINDS.contains(&e.kind.as_str())).cloned().collect() };
        let fx = extra(c);
        if !fx.is_empty() {
            m.insert("effects".into(), serde_json::to_value(fx).unwrap());
        }
        if let Some(i) = interp_json(&c.look.keys) {
            m.insert("interp".into(), i);
        }
        if let XContent::Title(t) = &c.content {
            m.insert("title".into(), serde_json::to_value(t).unwrap());
        }
        if let Some(a) = audio_of {
            if a.label != Label::None {
                m.insert("audio_label".into(), label_str(a.label));
            }
            let fx = extra(a);
            if !fx.is_empty() {
                m.insert("audio_effects".into(), serde_json::to_value(fx).unwrap());
            }
            if let Some(i) = interp_json(&a.look.keys) {
                m.insert("audio_interp".into(), i);
            }
        }
        (!m.is_empty()).then(|| serde_json::Value::Object(m).to_string())
    }

    fn metadata(&mut self, extras: Option<String>) {
        if let Some(v) = extras {
            self.w.open("metadata", &[]);
            self.w.empty("md", &[("key", MD_CLIP), ("value", &v)]);
            self.w.close();
        }
    }

    fn anchored(&mut self, items: &[Anchored<'a>], parent_offset: Time, parent_zero: Time) {
        for a in items {
            let off = parent_zero + (a.start() - parent_offset);
            match a {
                Anchored::Clip(l, c) => self.clip(c, None, Some(*l), off, &[], &c.markers),
                Anchored::Story(l, clips, xs, audio) => self.story(*l, off, clips, xs, *audio),
                Anchored::Caption(l, ti, q) => self.caption(*l, off, *ti, q),
            }
        }
    }

    fn story(&mut self, lane: i32, offset: Time, clips: &[&'a XClip], xs: &[XTransition], audio: bool) {
        let base = clips[0].start;
        let (l, o) = (lane.to_string(), rational(offset));
        self.w.open("spine", &[("lane", &l), ("offset", &o)]);
        let mut xi = 0;
        let outer = std::mem::replace(&mut self.in_audio_story, audio);
        for c in clips {
            while xi < xs.len() && xs[xi].at <= c.start {
                self.transition(&xs[xi], base, !audio, audio);
                xi += 1;
            }
            self.clip(c, None, None, c.start - base, &[], &c.markers);
        }
        self.in_audio_story = outer;
        while xi < xs.len() {
            self.transition(&xs[xi], base, !audio, audio);
            xi += 1;
        }
        self.w.close();
    }

    fn caption(&mut self, lane: i32, offset: Time, ti: usize, q: &Cue) {
        let Some(ct) = self.captions.get(ti) else { return };
        let role = caption_role(ct, ti);
        let (l, o, s, d) = (lane.to_string(), rational(offset), rational(GENERATOR_START), rational(q.end - q.start));
        let name: String = q.text.lines().next().unwrap_or("").chars().take(64).collect();
        self.w.open("caption", &[("lane", &l), ("offset", &o), ("name", &name), ("start", &s), ("duration", &d), ("role", &role)]);
        self.next_style += 1;
        let sid = format!("ts{}", self.next_style);
        let mut inner = format!("<text-style ref=\"{sid}\">");
        escape_text(&q.text, &mut inner);
        inner.push_str("</text-style>");
        let place = if ct.position[1] < 0.5 { "top" } else { "bottom" };
        self.w.raw_leaf("text", &[("placement", place)], &inner);
        self.w.open("text-style-def", &[("id", &sid)]);
        let st = &ct.style;
        let mut ta: Vec<(&str, String)> = vec![("font", st.font.clone()), ("fontSize", f6(st.size)), ("fontColor", color_attr(st.color))];
        if let Some((bg, _)) = st.background {
            ta.push(("backgroundColor", color_attr(bg)));
        }
        ta.push(("bold", if st.weight >= 600 { "1" } else { "0" }.into()));
        ta.push(("italic", if st.italic { "1" } else { "0" }.into()));
        let refs: Vec<(&str, &str)> = ta.iter().map(|(k, v)| (*k, v.as_str())).collect();
        self.w.empty("text-style", &refs);
        self.w.close();
        self.w.close();
    }

    fn generator_params(&mut self, c: &XClip) {
        match &c.content {
            XContent::Solid(col) => {
                let v = format!("{} {} {}", f6(col.r as f64), f6(col.g as f64), f6(col.b as f64));
                self.w.empty("param", &[("name", "Color"), ("key", SOLID_COLOR_KEY), ("value", &v)]);
                if col.a < 1.0 {
                    self.w.empty("param", &[("name", "razor.alpha"), ("key", "razor/alpha"), ("value", &f6(col.a as f64))]);
                }
            }
            XContent::Generator(e) => {
                for (n, p) in &e.params {
                    let v = serde_json::to_string(p).unwrap();
                    let key = format!("razor/{n}");
                    self.w.empty("param", &[("name", n), ("key", &key), ("value", &v)]);
                }
            }
            XContent::Shape(sh) => {
                let v = serde_json::to_string(sh).unwrap();
                self.w.empty("param", &[("name", "shape"), ("key", "razor/shape"), ("value", &v)]);
            }
            _ => {}
        }
    }

    /// Write a clip element. `lane` is None for storyline items; `audio_of` is the A1 clip
    /// riding inside a V1 clip.
    #[allow(clippy::too_many_arguments)]
    fn clip(&mut self, c: &'a XClip, audio_of: Option<&'a XClip>, lane: Option<i32>, offset: Time, anchored: &[Anchored<'a>], markers: &[XMarker]) {
        let tl = self.tl;
        let lane_s = lane.map(|l| l.to_string());
        let mut a: Vec<(&str, String)> = Vec::new();
        let local_zero;
        let audio_lane = lane.map(|l| l < 0).unwrap_or(self.in_audio_story);
        let video_side = !matches!(&c.content, XContent::Media { stream: XStream::Audio(_), .. }) && !(audio_lane && !matches!(c.content, XContent::Media { .. }));
        let common = |a: &mut Vec<(&str, String)>, zero: Time| {
            if let Some(l) = &lane_s {
                a.push(("lane", l.clone()));
            }
            a.push(("offset", rational(offset)));
            a.push(("name", c.name.clone()));
            a.push(("start", rational(zero)));
            a.push(("duration", rational(c.duration)));
            if !c.enabled {
                a.push(("enabled", "0".into()));
            }
        };
        let extras = self.extras(c, audio_of, markers);
        match &c.content {
            XContent::Media { media, speed, stream, .. } => {
                let m = &tl.media[*media];
                let retimed = !speed.is_normal();
                // Local time of the first frame. Unretimed clips use the media time (FCP's
                // own convention); retimed ones anchor their time map there too.
                local_zero = c.source_at(Time::ZERO).unwrap() + m.start_tc;
                a.push(("ref", self.asset_ids[*media].clone()));
                common(&mut a, local_zero);
                let is_audio = matches!(stream, XStream::Audio(_));
                let src_enable = if is_audio {
                    m.has_video.then_some("audio")
                } else if audio_of.is_none() && m.has_audio() {
                    Some("video")
                } else {
                    None
                };
                if let Some(s) = src_enable {
                    a.push(("srcEnable", s.into()));
                }
                if m.has_video && !is_audio {
                    a.push(("format", self.format_ids[&self.media_format_key(m)].clone()));
                }
                if is_audio || audio_of.is_some() {
                    a.push(("audioRole", if m.has_video { "dialogue" } else { "music" }.into()));
                }
                if let Some(ac) = audio_of.filter(|ac| ac.start != c.start || ac.duration != c.duration) {
                    a.push(("audioStart", rational(local_zero + (ac.start - c.start))));
                    a.push(("audioDuration", rational(ac.duration)));
                }
                let refs: Vec<(&str, &str)> = a.iter().map(|(k, v)| (*k, v.as_str())).collect();
                self.w.open("asset-clip", &refs);
                if retimed {
                    self.w.open("timeMap", &[]);
                    let mut pts: Vec<(Time, Time)> = vec![(Time::ZERO, c.source_at(Time::ZERO).unwrap())];
                    for k in &speed.remap {
                        if k.t > Time::ZERO && k.t < c.duration {
                            pts.push((k.t, c.source_at(k.t).unwrap()));
                        }
                    }
                    pts.push((c.duration, c.source_at(c.duration).unwrap()));
                    for (t, v) in pts {
                        let (ts, vs) = (rational(local_zero + t), rational(v + m.start_tc));
                        self.w.empty("timept", &[("time", &ts), ("value", &vs), ("interp", "linear")]);
                    }
                    self.w.close();
                }
                if !is_audio {
                    self.adjustments(&c.look, None, local_zero);
                }
                if is_audio || audio_of.is_some() {
                    // Audio keys are in the audio clip's own time; FCP's are the element's.
                    let (vol, z) = match audio_of {
                        Some(ac) => (&ac.look, local_zero + (ac.start - c.start)),
                        None => (&c.look, local_zero),
                    };
                    self.volume(vol, z);
                }
                self.anchored(anchored, c.start, local_zero);
                self.markers(markers, local_zero);
                self.metadata(extras);
                self.w.close();
            }
            XContent::Title(t) => {
                local_zero = GENERATOR_START;
                a.push(("ref", self.title_effect.clone().unwrap()));
                common(&mut a, local_zero);
                let refs: Vec<(&str, &str)> = a.iter().map(|(k, v)| (*k, v.as_str())).collect();
                self.w.open("title", &refs);
                self.next_style += 1;
                let sid = format!("ts{}", self.next_style);
                let text = if t.style.uppercase { t.text.to_uppercase() } else { t.text.clone() };
                let mut inner = format!("<text-style ref=\"{sid}\">");
                escape_text(&text, &mut inner);
                inner.push_str("</text-style>");
                self.w.raw_leaf("text", &[], &inner);
                self.w.open("text-style-def", &[("id", &sid)]);
                let st = &t.style;
                let k = self.frame.1 as f64 / 1080.0;
                let mut ta: Vec<(&str, String)> = vec![
                    ("font", st.font.clone()),
                    ("fontSize", f6(st.size * k)),
                    ("fontColor", color_attr(st.color)),
                    ("bold", if st.weight >= 600 { "1" } else { "0" }.into()),
                    ("italic", if st.italic { "1" } else { "0" }.into()),
                ];
                if let Some((col, width)) = st.stroke {
                    ta.push(("strokeColor", color_attr(col)));
                    ta.push(("strokeWidth", f6(width * k)));
                }
                if let Some(sh) = &st.shadow {
                    ta.push(("shadowColor", color_attr(sh.color)));
                    ta.push(("shadowBlurRadius", f6(sh.blur * k)));
                }
                if st.tracking != 0.0 {
                    ta.push(("kerning", f6(st.tracking)));
                }
                ta.push(("alignment", match st.align { Align::Left => "left", Align::Center => "center", Align::Right => "right" }.into()));
                if st.line_height != 1.0 {
                    ta.push(("lineSpacing", f6((st.line_height - 1.0) * st.size * k)));
                }
                let refs: Vec<(&str, &str)> = ta.iter().map(|(k, v)| (*k, v.as_str())).collect();
                self.w.empty("text-style", &refs);
                self.w.close();
                self.adjustments(&c.look, Some(t.position), local_zero);
                self.anchored(anchored, c.start, local_zero);
                self.markers(markers, local_zero);
                self.metadata(extras);
                self.w.close();
            }
            XContent::Solid(_) | XContent::Generator(_) | XContent::Shape(_) | XContent::Adjustment => {
                local_zero = GENERATOR_START;
                let uid = match &c.content {
                    XContent::Solid(_) => SOLID_UID.to_string(),
                    XContent::Generator(e) => e.kind.clone(),
                    XContent::Shape(_) => RAZOR_SHAPE_UID.into(),
                    _ => RAZOR_ADJUSTMENT_UID.into(),
                };
                a.push(("ref", self.gen_effects[&uid].clone()));
                common(&mut a, local_zero);
                let refs: Vec<(&str, &str)> = a.iter().map(|(k, v)| (*k, v.as_str())).collect();
                self.w.open("video", &refs);
                self.generator_params(c);
                // `video` has no metadata: Razor extras ride in a parameter.
                if let Some(x) = &extras {
                    self.w.empty("param", &[("name", "razor"), ("key", MD_CLIP), ("value", x)]);
                }
                self.adjustments(&c.look, None, local_zero);
                self.anchored(anchored, c.start, local_zero);
                self.markers(markers, local_zero);
                self.w.close();
            }
            XContent::Nested { seq, source_in } => {
                local_zero = *source_in;
                a.push(("ref", self.compound_ids[*seq].clone()));
                common(&mut a, local_zero);
                if audio_of.is_none() {
                    a.push(("srcEnable", if video_side { "video" } else { "audio" }.into()));
                }
                if let Some(ac) = audio_of.filter(|ac| ac.start != c.start || ac.duration != c.duration) {
                    a.push(("audioStart", rational(local_zero + (ac.start - c.start))));
                    a.push(("audioDuration", rational(ac.duration)));
                }
                let refs: Vec<(&str, &str)> = a.iter().map(|(k, v)| (*k, v.as_str())).collect();
                self.w.open("ref-clip", &refs);
                let audio_only = audio_of.is_none() && audio_lane;
                if !audio_only {
                    self.adjustments(&c.look, None, local_zero);
                }
                let vol = audio_of.map(|a| (&a.look, local_zero + (a.start - c.start))).or(audio_only.then_some((&c.look, local_zero)));
                if let Some((v, z)) = vol {
                    self.volume(v, z);
                }
                self.anchored(anchored, c.start, local_zero);
                self.markers(markers, local_zero);
                self.metadata(extras);
                self.w.close();
            }
            XContent::Multicam { mc, source_in, angle, audio_angle } => {
                local_zero = *source_in;
                a.push(("ref", self.multicam_ids[*mc].clone()));
                common(&mut a, local_zero);
                let audio_only = audio_of.is_none() && audio_lane;
                if audio_of.is_none() {
                    a.push(("srcEnable", if audio_only { "audio" } else { "video" }.into()));
                }
                let refs: Vec<(&str, &str)> = a.iter().map(|(k, v)| (*k, v.as_str())).collect();
                self.w.open("mc-clip", &refs);
                let vol = audio_of.map(|a| (&a.look, local_zero + (a.start - c.start))).or(audio_only.then_some((&c.look, local_zero)));
                if let Some((v, z)) = vol {
                    self.volume(v, z);
                }
                let angle_id = |i: u32| format!("razor-mc{}-angle{}", mc + 1, i + 1);
                let sound = if audio_only { audio_angle.unwrap_or(*angle) } else { audio_of.and_then(|a| if let XContent::Multicam { angle, audio_angle, .. } = a.content { Some(audio_angle.unwrap_or(angle)) } else { None }).unwrap_or(*angle) };
                if audio_only {
                    self.w.empty("mc-source", &[("angleID", &angle_id(sound)), ("srcEnable", "audio")]);
                } else {
                    let both = audio_of.is_some() && sound == *angle;
                    self.w.open("mc-source", &[("angleID", &angle_id(*angle)), ("srcEnable", if both { "all" } else { "video" })]);
                    self.adjustments(&c.look, None, local_zero);
                    self.w.close();
                    if audio_of.is_some() && !both {
                        self.w.empty("mc-source", &[("angleID", &angle_id(sound)), ("srcEnable", "audio")]);
                    }
                }
                self.anchored(anchored, c.start, local_zero);
                self.markers(markers, local_zero);
                self.metadata(extras);
                self.w.close();
            }
            XContent::Other(_) => unreachable!("written as gaps"),
        }
    }

    /// Integrated A1 audio for V1 clips: same file (or nested sequence or multicam), link and
    /// timing, a split edit allowed on unretimed media.
    fn integrate(&self, v1: &[&'a XClip], a1: Option<&'a XTrack>) -> HashMap<*const XClip, &'a XClip> {
        let mut out = HashMap::new();
        let Some(a1) = a1 else { return out };
        for v in v1 {
            if v.link.is_none() {
                continue;
            }
            let found = a1.clips.iter().find(|a| {
                if a.link != v.link || a.enabled != v.enabled {
                    return false;
                }
                let same = a.start == v.start && a.duration == v.duration;
                match (&v.content, &a.content) {
                    (XContent::Media { media, source_in, speed, stream: XStream::Video }, XContent::Media { media: m2, source_in: s2, speed: sp2, stream: XStream::Audio(0) }) => {
                        let split_ok = speed.is_normal() && *source_in + (a.start - v.start) >= Time::ZERO;
                        m2 == media && sp2 == speed && (same || split_ok) && (if same { s2 == source_in } else { *s2 == *source_in + (a.start - v.start) })
                    }
                    (XContent::Nested { seq, source_in }, XContent::Nested { seq: s2, source_in: i2 }) => seq == s2 && (if same { i2 == source_in } else { *i2 == *source_in + (a.start - v.start) && *i2 >= Time::ZERO }),
                    (XContent::Multicam { .. }, XContent::Multicam { .. }) => same && same_inner(&v.content, &a.content),
                    _ => false,
                }
            });
            if let Some(a) = found {
                out.insert(*v as *const XClip, a);
            }
        }
        out
    }

    fn spine(&mut self, part: &'a Timeline) {
        let v1: Vec<&'a XClip> = part.video.first().map(|t| t.clips.iter().collect()).unwrap_or_default();
        let end = part.end().max(part.captions.iter().flat_map(|c| c.cues.iter()).map(|q| q.end).max().unwrap_or(Time::ZERO));
        let a1 = part.audio.first();
        let mut integrated = self.integrate(&v1, a1);
        // V1 transitions: the A1 crossfade under a dissolve rides in it when both sides'
        // audio is integrated. Any other A1 transition needs its clips connected instead.
        let v1_tr: Vec<XTransition> = part.video.first().map(|t| t.transitions.clone()).unwrap_or_default();
        let mut with_audio: Vec<bool> = vec![false; v1_tr.len()];
        if let Some(a1) = a1 {
            let consumed_by = |integrated: &HashMap<*const XClip, &XClip>, a: Option<usize>| a.map(|i| integrated.values().find(|x| std::ptr::eq(**x, &a1.clips[i])).is_some());
            let v_at = |integrated: &HashMap<*const XClip, &XClip>, a: Option<usize>| a.and_then(|i| integrated.iter().find(|(_, x)| std::ptr::eq(**x, &a1.clips[i])).map(|(k, _)| *k));
            for x in &a1.transitions {
                let (o, i) = a1.sides(x.at);
                let y = v1_tr.iter().position(|y| y.at == x.at && y.before == x.before && y.after == x.after);
                let vo = v1.iter().position(|c| c.end() == x.at).map(|k| v1[k] as *const XClip);
                let vi = v1.iter().position(|c| c.start == x.at).map(|k| v1[k] as *const XClip);
                let ok = y.is_some()
                    && consumed_by(&integrated, o).unwrap_or(true)
                    && consumed_by(&integrated, i).unwrap_or(true)
                    && v_at(&integrated, o) == vo.filter(|_| o.is_some())
                    && v_at(&integrated, i) == vi.filter(|_| i.is_some());
                if ok {
                    with_audio[y.unwrap()] = true;
                } else {
                    for k in [o, i].into_iter().flatten() {
                        let p: *const XClip = &a1.clips[k];
                        integrated.retain(|_, x| !std::ptr::eq(*x, p));
                    }
                }
            }
        }
        let consumed: Vec<*const XClip> = integrated.values().map(|x| *x as *const XClip).collect();

        // Spine elements: V1 clips with gaps between and after.
        let mut els: Vec<SpineEl> = Vec::new();
        let mut cursor = Time::ZERO;
        for c in &v1 {
            if c.start > cursor {
                els.push(SpineEl { offset: cursor, duration: c.start - cursor, start: GENERATOR_START, el: El::Gap, anchored: vec![], markers: vec![] });
            }
            if let XContent::Other(k) = &c.content {
                self.warn(format!("{k} clips on V1 can't go in FCPXML; written as gaps"));
                els.push(SpineEl { offset: c.start, duration: c.duration, start: GENERATOR_START, el: El::Gap, anchored: vec![], markers: c.markers.clone() });
            } else {
                let zero = match &c.content {
                    XContent::Media { media, .. } => c.source_at(Time::ZERO).unwrap() + self.tl.media[*media].start_tc,
                    XContent::Nested { source_in, .. } | XContent::Multicam { source_in, .. } => *source_in,
                    _ => GENERATOR_START,
                };
                els.push(SpineEl { offset: c.start, duration: c.duration, start: zero, el: El::Clip(c, integrated.get(&(*c as *const XClip)).copied()), anchored: vec![], markers: c.markers.clone() });
            }
            cursor = c.end();
        }
        if end > cursor {
            els.push(SpineEl { offset: cursor, duration: end - cursor, start: GENERATOR_START, el: El::Gap, anchored: vec![], markers: vec![] });
        }
        // Sequence markers go on the element under them (as clip-local times).
        for m in &part.markers {
            if let Some(e) = els.iter_mut().find(|e| m.time >= e.offset && m.time < e.offset + e.duration).or(None) {
                let mut x = m.clone();
                x.time = m.time - e.offset;
                e.markers.push(x);
            } else if let Some(e) = els.last_mut() {
                let mut x = m.clone();
                x.time = m.time - e.offset;
                e.markers.push(x);
            } else {
                self.warn("markers on an empty sequence can't be written");
            }
        }
        // Connected clips and storylines.
        let mut anchors: Vec<Anchored<'a>> = Vec::new();
        for (ti, t) in part.video.iter().enumerate().skip(1) {
            for a in runs(t, |c| matches!(c.content, XContent::Other(_)), false) {
                anchors.extend(a.into_iter().map(|x| relane(x, ti as i32)));
            }
            if t.clips.iter().any(|c| matches!(c.content, XContent::Other(_))) {
                self.warn(format!("clips Razor read from other apps on V{} left out of FCPXML", ti + 1));
            }
        }
        for (ti, t) in part.audio.iter().enumerate() {
            let skip = |c: &XClip| consumed.contains(&(c as *const XClip)) || !matches!(c.content, XContent::Media { .. } | XContent::Nested { .. } | XContent::Multicam { .. });
            for a in runs(t, skip, true) {
                anchors.extend(a.into_iter().map(|x| relane(x, -(ti as i32 + 1))));
            }
        }
        let nv = part.video.len().max(1) as i32;
        for (ci, ct) in part.captions.iter().enumerate() {
            for q in &ct.cues {
                anchors.push(Anchored::Caption(nv + ci as i32, ci, q));
            }
        }
        for a in anchors {
            let s = a.start();
            match els.iter_mut().find(|e| s >= e.offset && s < e.offset + e.duration).or(None) {
                Some(e) => e.anchored.push(a),
                None => match els.last_mut() {
                    Some(e) => e.anchored.push(a),
                    None => self.warn("a connected clip had nothing to attach to"),
                },
            }
        }
        if part.video.iter().chain(part.audio.iter()).any(|t| !t.enabled) {
            self.warn("hidden and muted tracks are exported as normal (FCPXML has no track switches)");
        }

        self.w.open("spine", &[]);
        let mut ti = 0;
        for e in &els {
            while ti < v1_tr.len() && v1_tr[ti].at <= e.offset {
                self.transition(&v1_tr[ti], Time::ZERO, true, with_audio[ti]);
                ti += 1;
            }
            match &e.el {
                El::Gap => {
                    let (o, d, s) = (rational(e.offset), rational(e.duration), rational(e.start));
                    self.w.open("gap", &[("name", "Gap"), ("offset", &o), ("start", &s), ("duration", &d)]);
                    let anchored = e.anchored.clone();
                    self.anchored(&anchored, e.offset, e.start);
                    self.markers(&e.markers, e.start);
                    let colors = e.markers.iter().any(|m| m.color != Label::None).then(|| serde_json::json!({ "marker_colors": e.markers.iter().map(|m| label_str(m.color)).collect::<Vec<_>>() }).to_string());
                    self.metadata(colors);
                    self.w.close();
                }
                El::Clip(c, audio) => {
                    let anchored = e.anchored.clone();
                    self.clip(c, *audio, None, e.offset, &anchored, &e.markers);
                }
            }
        }
        while ti < v1_tr.len() {
            self.transition(&v1_tr[ti], Time::ZERO, true, with_audio[ti]);
            ti += 1;
        }
        self.w.close();
    }

    fn transition(&mut self, x: &XTransition, base: Time, video: bool, audio: bool) {
        let (o, d) = (rational(x.at - x.before - base), rational(x.duration()));
        let name = registry::get(&x.kind).filter(|_| video).map(|d| d.name).unwrap_or(if video { "Cross Dissolve" } else { "Audio Crossfade" });
        self.w.open("transition", &[("name", name), ("offset", &o), ("duration", &d)]);
        if video {
            if let Some(id) = self.dissolve_effect.clone() {
                self.w.empty("filter-video", &[("ref", &id), ("name", "Cross Dissolve")]);
            }
        }
        if audio {
            if let Some(id) = self.xfade_effect.clone() {
                self.w.empty("filter-audio", &[("ref", &id), ("name", "Audio Crossfade")]);
            }
        }
        self.w.close();
    }
}

fn relane(a: Anchored<'_>, lane: i32) -> Anchored<'_> {
    match a {
        Anchored::Clip(_, c) => Anchored::Clip(lane, c),
        Anchored::Story(_, c, x, au) => Anchored::Story(lane, c, x, au),
        other => other,
    }
}

/// Clips of a connected track grouped for FCP: touching clips joined by a transition (and
/// head or tail fades) become one storyline, the rest single connected clips.
fn runs<'b>(t: &'b XTrack, skip: impl Fn(&XClip) -> bool, audio: bool) -> Vec<Vec<Anchored<'b>>> {
    let clips: Vec<&XClip> = t.clips.iter().filter(|c| !skip(c)).collect();
    let tr_at = |at: Time| t.transitions.iter().find(|x| x.at == at);
    let mut groups: Vec<Vec<&XClip>> = Vec::new();
    for c in clips {
        match groups.last_mut() {
            Some(g) if g.last().unwrap().end() == c.start && tr_at(c.start).is_some() => g.push(c),
            _ => groups.push(vec![c]),
        }
    }
    groups
        .into_iter()
        .map(|g| {
            let xs: Vec<XTransition> = t.transitions.iter().filter(|x| g.iter().any(|c| c.start == x.at || c.end() == x.at)).cloned().collect();
            if xs.is_empty() {
                g.into_iter().map(|c| Anchored::Clip(0, c)).collect()
            } else {
                vec![Anchored::Story(0, g, xs, audio)]
            }
        })
        .collect()
}

/// FCP caption role: `iTT?captionFormat=ITT.<language>`.
fn caption_role(c: &CaptionTrack, _i: usize) -> String {
    let lang = if c.language.trim().is_empty() { "en" } else { c.language.trim() };
    format!("iTT?captionFormat=ITT.{lang}")
}

/// Write a timeline as FCPXML.
pub fn write(tl: &Timeline, opts: &FcpxmlOptions) -> Exported {
    let mut warnings = lossy_warnings(tl, Caps { keys: true, effects: true, captions: true, all_params: false });
    let mut t = tl.clone();
    t.sort();
    t.center_transitions();
    let mut wr = Writer {
        tl: &t,
        frame: (t.width, t.height),
        rate: t.rate,
        captions: &[],
        w: XmlWriter::new(),
        asset_ids: Vec::new(),
        format_ids: HashMap::new(),
        title_effect: None,
        dissolve_effect: None,
        xfade_effect: None,
        gen_effects: HashMap::new(),
        compound_ids: Vec::new(),
        multicam_ids: Vec::new(),
        next_style: 0,
        next_id: 0,
        in_audio_story: false,
        warnings: Vec::new(),
    };
    wr.w.declaration(Some("fcpxml"));
    wr.w.open("fcpxml", &[("version", &opts.version)]);
    wr.resources();
    wr.w.open("library", &[]);
    wr.w.open("event", &[("name", &opts.event_name)]);
    wr.w.open("project", &[("name", &t.name)]);
    wr.sequence(&t);
    warnings.extend(wr.warnings.drain(..));
    let text = wr.w.finish();
    Exported { text, warnings }
}

pub fn export(project: &Project, seq: SequenceId, opts: &FcpxmlOptions) -> Result<Exported> {
    let (tl, mut w) = Timeline::from_sequence(project, seq)?;
    let mut out = write(&tl, opts);
    w.append(&mut out.warnings);
    out.warnings = w;
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Reading.

fn t_attr(e: &Element, k: &str) -> Option<Time> {
    e.attr(k).and_then(parse_rational)
}

struct Asset {
    media: usize,
    start: Time,
    has_video: bool,
    has_audio: bool,
    duration: Option<Time>,
}

struct Reader<'a> {
    project: &'a Project,
    /// Captions found so far: (role, lane, start, end, text).
    cues: Vec<(String, i32, Time, Time, String)>,
    /// Compound / multicam index per `media` resource id.
    compound_of: HashMap<String, usize>,
    multicam_of: HashMap<String, (usize, Vec<String>)>,
    tl: Timeline,
    res: HashMap<String, &'a Element>,
    assets: HashMap<String, Asset>,
    styles: HashMap<String, &'a Element>,
    warnings: Vec<String>,
    next_link: u32,
    /// Storyline transitions: lane, (has video, has audio), transition.
    pending_tr: Vec<(i32, (bool, bool), XTransition)>,
    inherit_name: Option<String>,
    opts: &'a ImportOptions<'a>,
}

/// Linear map from clip-local time to media time, built from `timept`s.
struct TimeMap(Vec<(Time, Time)>);

impl TimeMap {
    fn from(e: &Element) -> Option<TimeMap> {
        let tm = e.child("timeMap")?;
        let mut pts: Vec<(Time, Time)> = tm.children_named("timept").filter_map(|p| Some((t_attr(p, "time")?, t_attr(p, "value")?))).collect();
        pts.sort_by_key(|p| p.0);
        (!pts.is_empty()).then_some(TimeMap(pts))
    }
    fn map(&self, t: Time) -> Time {
        let p = &self.0;
        if p.len() == 1 {
            return p[0].1;
        }
        let i = match p.iter().position(|x| x.0 > t) {
            Some(0) => 0,
            Some(i) => i - 1,
            None => p.len() - 2,
        };
        let (a, b) = (p[i], p[i + 1]);
        let span = (b.0 - a.0).0;
        if span == 0 {
            return a.1;
        }
        let k = (t - a.0).0 as f64 / span as f64;
        Time(a.1 .0 + ((b.1 .0 - a.1 .0) as f64 * k).round() as i64)
    }
}

const CLIP_ITEMS: &[&str] = &["asset-clip", "clip", "sync-clip", "ref-clip", "mc-clip", "video", "audio", "title", "gap", "audition", "spine"];

impl<'a> Reader<'a> {
    fn warn(&mut self, s: impl Into<String>) {
        let s = s.into();
        if !self.warnings.contains(&s) {
            self.warnings.push(s);
        }
    }

    fn asset(&mut self, id: &str) -> Option<&Asset> {
        if !self.assets.contains_key(id) {
            let a = *self.res.get(id)?;
            if a.name != "asset" {
                return None;
            }
            let src = a
                .children_named("media-rep")
                .find(|m| m.attr("kind").unwrap_or("original-media") == "original-media")
                .or_else(|| a.child("media-rep"))
                .and_then(|m| m.attr("src"))
                .or_else(|| a.attr("src"))
                .unwrap_or("");
            let path = match url_to_path(src) {
                Some(p) => {
                    let pp = std::path::Path::new(&p);
                    match (&self.opts.base_dir, pp.is_relative() && !p.is_empty()) {
                        (Some(b), true) => b.join(pp).to_string_lossy().into_owned(),
                        _ => p,
                    }
                }
                None => {
                    self.warn(format!("asset {} isn't a local file ({src})", a.attr("name").unwrap_or(id)));
                    src.to_string()
                }
            };
            let name = a.attr("name").map(str::to_string).unwrap_or_else(|| file_name(&path).to_string());
            let mut m = XMedia::new(path, name);
            let has_video = a.attr("hasVideo") == Some("1");
            let has_audio = a.attr("hasAudio") == Some("1");
            m.has_video = has_video;
            m.start_tc = t_attr(a, "start").unwrap_or(Time::ZERO);
            let duration = t_attr(a, "duration");
            let fmt = a.attr("format").and_then(|f| self.res.get(f).copied());
            // Stills have no length and a format without a frame rate.
            let rateless = fmt.map(|f| f.attr("frameDuration").is_none() && f.attr("name").and_then(parse_format_name).and_then(|n| n.2).is_none()).unwrap_or(false);
            let still = has_video && (duration == Some(Time::ZERO) || rateless);
            m.duration = if still { Some(Time::MAX) } else { duration };
            m.kind = if still { MediaKind::Image } else if has_video { MediaKind::Video } else { MediaKind::Audio };
            if let Some(f) = fmt {
                let named = f.attr("name").and_then(parse_format_name);
                m.rate = f.attr("frameDuration").and_then(rate_from_frame_duration).or(named.and_then(|n| n.2));
                if let (Some(w), Some(h)) = (f.attr("width").and_then(|v| v.parse().ok()), f.attr("height").and_then(|v| v.parse().ok())) {
                    m.size = Some((w, h));
                } else if let Some((w, h, _)) = named {
                    m.size = Some((w, h));
                }
            }
            m.audio_channels = if has_audio { a.attr("audioChannels").and_then(|v| v.parse().ok()).unwrap_or(2) } else { 0 };
            m.audio_rate = a.attr("audioRate").and_then(|v| v.parse().ok()).unwrap_or(48000);
            m.audio_streams = a.attr("audioSources").and_then(|v| v.parse().ok()).unwrap_or(1);
            let start = m.start_tc;
            let idx = self.tl.media_index(m);
            self.assets.insert(id.to_string(), Asset { media: idx, start, has_video, has_audio, duration });
        }
        self.assets.get(id)
    }

    /// Keyframes of a `param` inside an adjustment: (clip-local time, value text, easing).
    fn param_keys<'e>(adj: &'e Element, name: &str, local_zero: Time) -> Vec<(Time, &'e str, Interp)> {
        let Some(p) = adj.children_named("param").find(|p| p.attr("name") == Some(name)) else { return Vec::new() };
        let Some(ka) = p.child("keyframeAnimation") else { return Vec::new() };
        let mut v: Vec<(Time, &str, Interp)> = ka.children_named("keyframe").filter_map(|k| Some((t_attr(k, "time")? - local_zero, k.attr("value")?, interp_from(k.attr("interp"))))).collect();
        v.sort_by_key(|k| k.0);
        v
    }

    /// Look of an element. `title_off` is a title's own text position in FCP units, taken out
    /// of its transform.
    fn look(&self, e: &Element, local_zero: Time, title_off: [f64; 2]) -> XLook {
        let (w, h) = (self.tl.width, self.tl.height);
        let mut l = XLook::default();
        let pos = |p: [f64; 2]| from_fcp_pos([p[0] - title_off[0], p[1] - title_off[1]], w, h);
        let db = |a: &str| a.trim_end_matches("dB").trim().parse::<f64>().ok();
        if let Some(t) = e.child("adjust-transform").filter(|t| t.attr("enabled") != Some("0")) {
            if let Some(p) = t.attr("position").and_then(pair).map(pos).filter(|p| *p != [0.5, 0.5]) {
                l.position = Some(p);
            }
            if let Some(s) = t.attr("scale").and_then(pair).filter(|s| *s != [1.0, 1.0]) {
                l.scale = Some([s[0] * 100.0, s[1] * 100.0]);
            }
            if let Some(r) = t.attr("rotation").and_then(|r| r.parse::<f64>().ok()).filter(|r| *r != 0.0) {
                l.rotation = Some(-r);
            }
            l.keys.position = Self::param_keys(t, "position", local_zero).into_iter().filter_map(|(t, v, i)| Some(XKey { t, v: pos(pair(v)?), interp: i })).collect();
            l.keys.scale = Self::param_keys(t, "scale", local_zero).into_iter().filter_map(|(t, v, i)| pair(v).map(|s| XKey { t, v: [s[0] * 100.0, s[1] * 100.0], interp: i })).collect();
            l.keys.rotation = Self::param_keys(t, "rotation", local_zero).into_iter().filter_map(|(t, v, i)| v.trim().parse::<f64>().ok().map(|r| XKey { t, v: 0.0 - r + 0.0, interp: i })).collect();
        }
        if let Some(b) = e.child("adjust-blend") {
            if let Some(a) = b.attr("amount").and_then(|v| v.parse::<f64>().ok()).filter(|a| *a != 1.0) {
                l.opacity = Some(a * 100.0);
            }
            l.keys.opacity = Self::param_keys(b, "amount", local_zero).into_iter().filter_map(|(t, v, i)| v.trim().parse::<f64>().ok().map(|a| XKey { t, v: a * 100.0, interp: i })).collect();
        }
        if let Some(v) = e.child("adjust-volume") {
            if let Some(d) = v.attr("amount").and_then(db).filter(|d| *d != 0.0) {
                l.volume_db = Some(d);
            }
            l.keys.volume_db = Self::param_keys(v, "amount", local_zero).into_iter().filter_map(|(t, v, i)| db(v).map(|d| XKey { t, v: d, interp: i })).collect();
        }
        // Animated properties: the static value is the first key's.
        if let Some(k) = l.keys.position.first() {
            l.position = Some(k.v);
        }
        if let Some(k) = l.keys.scale.first() {
            l.scale = Some(k.v);
        }
        if let Some(k) = l.keys.rotation.first() {
            l.rotation = Some(k.v);
        }
        if let Some(k) = l.keys.opacity.first() {
            l.opacity = Some(k.v);
        }
        if let Some(k) = l.keys.volume_db.first() {
            l.volume_db = Some(k.v);
        }
        if let Some(c) = e.child("adjust-crop").filter(|c| c.attr("enabled") != Some("0")) {
            let rect = match c.attr("mode") {
                Some("crop") => c.child("crop-rect"),
                _ => c.child("trim-rect"),
            };
            if let Some(r) = rect {
                let k = h.max(1) as f64 / w.max(1) as f64;
                let g = |n: &str| r.attr(n).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
                let v = [g("left") * k, g("top"), g("right") * k, g("bottom")];
                if v != [0.0; 4] {
                    l.crop = Some(v);
                }
            }
        }
        if let Some(c) = e.child("adjust-conform") {
            match c.attr("type") {
                Some("fill") => l.fit = Some("fill".into()),
                Some("none") => l.fit = Some("none".into()),
                _ => {}
            }
        }
        l
    }

    /// Razor extras written on an element (`md` in its metadata, or a `razor` param).
    fn extras(e: &Element) -> serde_json::Value {
        let v = e
            .child("metadata")
            .and_then(|m| m.children_named("md").find(|d| d.attr("key") == Some(MD_CLIP)))
            .and_then(|d| d.attr("value"))
            .or_else(|| e.children_named("param").find(|p| p.attr("key") == Some(MD_CLIP)).and_then(|p| p.attr("value")));
        v.and_then(|v| serde_json::from_str(v).ok()).unwrap_or(serde_json::Value::Null)
    }

    /// Apply extras to a clip: label, effects FCP can't hold, exact easing. `audio` picks the
    /// audio side's entries.
    fn apply_extras(&self, c: &mut XClip, x: &serde_json::Value, audio: bool, video: bool) {
        if x.is_null() {
            return;
        }
        let k = |n: &str| if audio { format!("audio_{n}") } else { n.to_string() };
        if let Some(l) = x.get(k("label")).and_then(|v| serde_json::from_value::<Label>(v.clone()).ok()) {
            c.label = l;
        }
        if let Some(i) = x.get(k("interp")) {
            let get = |n: &str| i.get(n).and_then(|v| serde_json::from_value::<Vec<Interp>>(v.clone()).ok()).unwrap_or_default();
            fn put<T>(keys: &mut [XKey<T>], v: Vec<Interp>) {
                if keys.len() == v.len() {
                    for (k, i) in keys.iter_mut().zip(v) {
                        k.interp = i;
                    }
                }
            }
            let ks = &mut c.look.keys;
            put(&mut ks.opacity, get("opacity"));
            put(&mut ks.position, get("position"));
            put(&mut ks.scale, get("scale"));
            put(&mut ks.rotation, get("rotation"));
            put(&mut ks.volume_db, get("volume_db"));
        }
        if let Some(fx) = x.get(k("effects")).and_then(|v| serde_json::from_value::<Vec<EffectInstance>>(v.clone()).ok()) {
            if !fx.is_empty() {
                let mut effects = self.project.intrinsic_effects(video, !video);
                crate::model::apply_look(&mut effects, &c.look);
                effects.extend(fx);
                c.effects = effects;
            }
        }
    }

    fn markers(&self, e: &Element, local_zero: Time) -> Vec<XMarker> {
        let one = self.tl.rate.frame_duration();
        let mut out = Vec::new();
        for m in e.elements() {
            let kind = match m.name.as_str() {
                "marker" if m.attr("completed").is_some() => MarkerKind::Todo,
                "marker" => MarkerKind::Standard,
                "chapter-marker" => MarkerKind::Chapter,
                _ => continue,
            };
            let Some(s) = t_attr(m, "start") else { continue };
            let d = t_attr(m, "duration").unwrap_or(Time::ZERO);
            out.push(XMarker {
                time: s - local_zero,
                duration: if d <= one { Time::ZERO } else { d },
                name: m.attr("value").unwrap_or("").to_string(),
                note: m.attr("note").unwrap_or("").to_string(),
                color: Label::None,
                kind,
            });
        }
        out
    }

    fn title(&self, e: &Element) -> Title {
        let mut text = String::new();
        let mut style_ref = None;
        for t in e.children_named("text") {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&t.text());
            if style_ref.is_none() {
                style_ref = t.child("text-style").and_then(|s| s.attr("ref")).map(str::to_string);
            }
        }
        let mut style = TextStyle::default();
        let k = 1080.0 / self.tl.height.max(1) as f64;
        let def = style_ref.as_deref().and_then(|r| e.children_named("text-style-def").find(|d| d.attr("id") == Some(r)).or_else(|| self.styles.get(r).copied()));
        if let Some(ts) = def.and_then(|d| d.child("text-style")) {
            if let Some(f) = ts.attr("font") {
                style.font = f.to_string();
            }
            if let Some(s) = ts.attr("fontSize").and_then(|v| v.parse::<f64>().ok()) {
                style.size = s * k;
            }
            if let Some(c) = ts.attr("fontColor").and_then(parse_color) {
                style.color = c;
            }
            match ts.attr("bold") {
                Some("1") => style.weight = 700,
                Some("0") => style.weight = 400,
                _ => {
                    if ts.attr("fontFace").map(|f| f.to_lowercase().contains("bold")).unwrap_or(false) {
                        style.weight = 700
                    } else {
                        style.weight = 400
                    }
                }
            }
            style.italic = ts.attr("italic") == Some("1");
            style.align = match ts.attr("alignment") {
                Some("left") => Align::Left,
                Some("right") => Align::Right,
                _ => Align::Center,
            };
            if let (Some(c), Some(wd)) = (ts.attr("strokeColor").and_then(parse_color), ts.attr("strokeWidth").and_then(|v| v.parse::<f64>().ok())) {
                style.stroke = Some((c, wd * k));
            }
            if let Some(c) = ts.attr("shadowColor").and_then(parse_color) {
                let blur = ts.attr("shadowBlurRadius").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) * k;
                style.shadow = Some(Shadow { color: c, offset: [0.0, 0.0], blur });
            }
            if let Some(ls) = ts.attr("lineSpacing").and_then(|v| v.parse::<f64>().ok()) {
                if style.size > 0.0 {
                    style.line_height = 1.0 + ls * k / style.size;
                }
            }
            if let Some(kr) = ts.attr("kerning").and_then(|v| v.parse::<f64>().ok()) {
                style.tracking = kr;
            }
        }
        let pos = e.child("adjust-transform").and_then(|t| t.attr("position")).and_then(pair).map(|p| from_fcp_pos(p, self.tl.width, self.tl.height)).unwrap_or([0.5, 0.5]);
        Title { text, style, position: pos, max_width: 1.0, anim_in: TextAnim::None, anim_out: TextAnim::None, anim_duration: Time::from_millis(400) }
    }

    /// Generator `video` element: FCP's Custom solid, or Razor's own generators, shapes and
    /// adjustment layers.
    fn generator(&mut self, fx: &Element, e: &Element) -> Option<XContent> {
        let uid = fx.attr("uid").unwrap_or("");
        let param = |n: &str| e.children_named("param").find(|p| p.attr("name") == Some(n) || p.attr("key") == Some(n)).and_then(|p| p.attr("value"));
        if uid.contains("Solids.localized/Custom.localized") || uid == SOLID_UID {
            let mut c = param("Color").and_then(parse_color).unwrap_or(Rgba::BLACK);
            if let Some(a) = param("razor/alpha").and_then(|v| v.parse::<f32>().ok()) {
                c.a = a;
            }
            return Some(XContent::Solid(c));
        }
        if uid == RAZOR_SHAPE_UID {
            return param("razor/shape").and_then(|v| serde_json::from_str(v).ok()).map(XContent::Shape);
        }
        if uid == RAZOR_ADJUSTMENT_UID {
            return Some(XContent::Adjustment);
        }
        if let Some(mut g) = self.project.new_effect(uid).filter(|g| registry::get(&g.kind).map(|d| d.kind == registry::EffectKind::Generator).unwrap_or(false)) {
            for (n, p) in g.params.iter_mut() {
                if let Some(v) = param(&format!("razor/{n}")).and_then(|v| serde_json::from_str::<Param>(v).ok()) {
                    *p = v;
                }
            }
            return Some(XContent::Generator(g));
        }
        let n = fx.attr("name").unwrap_or(uid);
        self.warn(format!("generator \"{n}\" has no Razor match; left out"));
        None
    }

    /// Read a compound clip's sequence once into `tl.compounds`.
    fn compound(&mut self, rid: &str) -> Option<usize> {
        if let Some(i) = self.compound_of.get(rid) {
            return Some(*i);
        }
        let media = self.res.get(rid).copied()?;
        let sq = media.child("sequence")?;
        let fmt = sq.attr("format").and_then(|f| self.res.get(f).copied());
        let named = fmt.and_then(|f| f.attr("name")).and_then(parse_format_name);
        let rate = fmt.and_then(|f| f.attr("frameDuration")).and_then(rate_from_frame_duration).or(named.and_then(|n| n.2)).unwrap_or(self.tl.rate);
        let w = fmt.and_then(|f| f.attr("width")).and_then(|v| v.parse().ok()).or(named.map(|n| n.0)).unwrap_or(self.tl.width);
        let h = fmt.and_then(|f| f.attr("height")).and_then(|v| v.parse().ok()).or(named.map(|n| n.1)).unwrap_or(self.tl.height);
        let mut part = Timeline::new(media.attr("name").unwrap_or("Compound Clip"), w, h, rate);
        part.video.push(XTrack::new("V1"));
        part.audio.push(XTrack::new("A1"));
        // Read it with the compound in place of the current timeline (media stay shared).
        self.swap_part(&mut part);
        let saved_tr = std::mem::take(&mut self.pending_tr);
        let saved_cues = std::mem::take(&mut self.cues);
        let tc = t_attr(sq, "tcStart").unwrap_or(Time::ZERO);
        if let Some(sp) = sq.child("spine") {
            self.spine(sp, Time::ZERO, 0, None, true, true, true);
        }
        self.finish_part(tc, seq_meta(sq));
        self.pending_tr = saved_tr;
        self.cues = saved_cues;
        self.swap_part(&mut part);
        self.tl.compounds.push(part);
        let i = self.tl.compounds.len() - 1;
        self.compound_of.insert(rid.to_string(), i);
        Some(i)
    }

    /// Swap the tracks, markers and captions being read with `part`'s.
    fn swap_part(&mut self, part: &mut Timeline) {
        std::mem::swap(&mut self.tl.name, &mut part.name);
        std::mem::swap(&mut self.tl.width, &mut part.width);
        std::mem::swap(&mut self.tl.height, &mut part.height);
        std::mem::swap(&mut self.tl.rate, &mut part.rate);
        std::mem::swap(&mut self.tl.video, &mut part.video);
        std::mem::swap(&mut self.tl.audio, &mut part.audio);
        std::mem::swap(&mut self.tl.markers, &mut part.markers);
        std::mem::swap(&mut self.tl.captions, &mut part.captions);
    }

    /// After a storyline is read: transitions onto their tracks, captions into tracks,
    /// overlaps spread, links restored.
    fn finish_part(&mut self, tc: Time, meta: serde_json::Value) {
        if tc != Time::ZERO {
            shift_all(&mut self.tl, -tc);
            for x in &mut self.pending_tr {
                x.2.at -= tc;
            }
            for q in &mut self.cues {
                q.2 -= tc;
                q.3 -= tc;
            }
        }
        let tl = &mut self.tl;
        // Storyline transitions: video on the lane's track and the audio crossfade on its audio
        // track when the transition carries one. Audio storylines (negative lanes) only fade
        // sound.
        for (lane, (has_video, has_audio), x) in std::mem::take(&mut self.pending_tr) {
            if lane >= 0 && has_video {
                if let Some(t) = tl.video.get_mut(lane as usize) {
                    let (o, i) = t.sides(x.at);
                    if o.is_some() || i.is_some() {
                        t.transitions.push(x.clone());
                    }
                }
            }
            if has_audio || lane < 0 {
                let ai = if lane >= 0 { lane as usize } else { (-lane - 1) as usize };
                if let Some(t) = tl.audio.get_mut(ai) {
                    let (o, i) = t.sides(x.at);
                    if o.is_some() || i.is_some() {
                        t.transitions.push(XTransition { kind: "razor.transition.audio_crossfade".into(), ..x });
                    }
                }
            }
        }
        // Captions: one track per role and lane, settings from Razor's metadata when there.
        let mut groups: Vec<((String, i32), Vec<(Time, Time, String)>)> = Vec::new();
        for (role, lane, a, b, text) in std::mem::take(&mut self.cues) {
            match groups.iter_mut().find(|g| g.0 == (role.clone(), lane)) {
                Some(g) => g.1.push((a, b, text)),
                None => groups.push(((role, lane), vec![(a, b, text)])),
            }
        }
        groups.sort_by_key(|g| g.0 .1);
        let saved: Vec<serde_json::Value> = meta.get("captions").and_then(|c| c.as_array()).cloned().unwrap_or_default();
        for (gi, ((role, _), mut cues)) in groups.into_iter().enumerate() {
            cues.sort_by_key(|c| c.0);
            let lang = role.rsplit_once('.').map(|(_, l)| l.to_string()).unwrap_or_else(|| "en".into());
            let list: Vec<Cue> = cues.into_iter().map(|(a, b, text)| Cue { id: CueId(0), start: a, end: b, text, words: Vec::new() }).collect();
            let mut ct = crate::captions::caption_track(self.project, &format!("Captions ({lang})"), &lang, list);
            if let Some(m) = saved.get(gi).filter(|m| m.get("role").and_then(|r| r.as_str()) == Some(role.as_str())) {
                if let Some(n) = m.get("name").and_then(|v| v.as_str()) {
                    ct.name = n.to_string();
                }
                if let Some(v) = m.get("style").and_then(|v| serde_json::from_value(v.clone()).ok()) {
                    ct.style = v;
                }
                if let Some(v) = m.get("look").and_then(|v| serde_json::from_value(v.clone()).ok()) {
                    ct.look = v;
                }
                if let Some(v) = m.get("highlight").and_then(|v| serde_json::from_value(v.clone()).ok()) {
                    ct.highlight = v;
                }
                if let Some(v) = m.get("position").and_then(|v| serde_json::from_value(v.clone()).ok()) {
                    ct.position = v;
                }
                ct.burn_in = m.get("burn_in").and_then(|v| v.as_bool()).unwrap_or(ct.burn_in);
                ct.enabled = m.get("enabled").and_then(|v| v.as_bool()).unwrap_or(ct.enabled);
                if let Some(words) = m.get("words").and_then(|v| serde_json::from_value::<Vec<Vec<Word>>>(v.clone()).ok()) {
                    if words.len() == ct.cues.len() {
                        for (q, w) in ct.cues.iter_mut().zip(words) {
                            q.words = w;
                        }
                    }
                }
            }
            tl.captions.push(ct);
        }
        spread_overlaps(tl);
        tl.sort();
        tl.auto_link();
    }

    /// Read a multicam once: its index, angle ids in order, and its tcStart.
    fn multicam(&mut self, rid: &str) -> Option<(usize, Vec<String>, Time)> {
        let media = self.res.get(rid).copied()?;
        let mc = media.child("multicam")?;
        let tc = t_attr(mc, "tcStart").unwrap_or(Time::ZERO);
        if let Some((i, ids)) = self.multicam_of.get(rid) {
            return Some((*i, ids.clone(), tc));
        }
        let mut angles = Vec::new();
        let mut ids = Vec::new();
        for a in mc.children_named("mc-angle") {
            // The angle's file: its first clip. Angle source time = multicam time + offset.
            let Some(c) = a.elements().find(|c| matches!(c.name.as_str(), "asset-clip" | "video" | "audio" | "clip")) else { continue };
            let c = if c.name == "clip" { c.elements().find(|x| matches!(x.name.as_str(), "video" | "audio" | "asset-clip")).unwrap_or(c) } else { c };
            let Some(asset) = c.attr("ref").map(str::to_string) else { continue };
            let Some(info) = self.asset(&asset) else { continue };
            let (media_i, astart) = (info.media, info.start);
            let off = t_attr(c, "offset").unwrap_or(Time::ZERO) - tc;
            let start = t_attr(c, "start").unwrap_or(astart);
            if a.elements().filter(|x| x.name != "gap").count() > 1 {
                self.warn("multicam angles with more than one clip use their first clip");
            }
            ids.push(a.attr("angleID").unwrap_or("").to_string());
            angles.push(XAngle { name: a.attr("name").unwrap_or("").to_string(), media: media_i, offset: (start - astart) - off });
        }
        if angles.is_empty() {
            return None;
        }
        let duration = t_attr(mc, "duration").unwrap_or(Time::ZERO);
        self.tl.multicams.push(XMulticam { name: media.attr("name").unwrap_or("Multicam").to_string(), angles, duration });
        let i = self.tl.multicams.len() - 1;
        self.multicam_of.insert(rid.to_string(), (i, ids.clone()));
        Some((i, ids, tc))
    }

    fn push(&mut self, video: bool, lane: i32, c: XClip) {
        let list = if video { &mut self.tl.video } else { &mut self.tl.audio };
        let idx = if video { lane.max(0) as usize } else if lane >= 0 { lane as usize } else { (-lane - 1) as usize };
        while list.len() <= idx {
            let n = list.len() + 1;
            list.push(XTrack::new(format!("{}{n}", if video { "V" } else { "A" })));
        }
        list[idx].clips.push(c);
    }

    /// One story element. `seq_start` is where it starts in sequence time; `lane` is the
    /// track lane it lands on; `window` trims what it makes (containers trim their content);
    /// `main` says it's in the primary storyline (its markers are sequence markers).
    fn element(&mut self, e: &'a Element, seq_start: Time, lane: i32, window: Option<TimeRange>, main: bool, enabled: bool) -> Time {
        let local_start = t_attr(e, "start").unwrap_or(Time::ZERO);
        let shift = seq_start - local_start;
        let en = enabled && e.attr("enabled") != Some("0");
        let mut duration = t_attr(e, "duration");
        let name = e.attr("name").map(str::to_string).or_else(|| self.inherit_name.clone()).unwrap_or_default();
        let mut made: Vec<(bool, XClip)> = Vec::new();
        match e.name.as_str() {
            "asset-clip" | "video" | "audio" => {
                let Some(r) = e.attr("ref") else { return duration.unwrap_or(Time::ZERO) };
                let r = r.to_string();
                if let Some(fx) = self.res.get(&r).copied().filter(|x| x.name == "effect") {
                    let dur = duration.unwrap_or(Time::ZERO);
                    if let Some(content) = self.generator(fx, e) {
                        let mut c = XClip::new(name.clone(), seq_start, dur, content);
                        c.enabled = en;
                        c.look = self.look(e, local_start, [0.0, 0.0]);
                        c.look.volume_db = None;
                        c.look.keys.volume_db.clear();
                        made.push((true, c));
                    }
                } else if let Some(a) = self.asset(&r) {
                    let (media, astart, hv, ha, adur) = (a.media, a.start, a.has_video, a.has_audio, a.duration);
                    let dur = duration.or(adur.map(|d| d - (local_start - astart))).unwrap_or(Time::ZERO);
                    duration = Some(dur);
                    let src_enable = e.attr("srcEnable").unwrap_or("all");
                    let want_v = hv && e.name != "audio" && src_enable != "audio";
                    let want_a = ha && e.name != "video" && src_enable != "video";
                    let tm = TimeMap::from(e);
                    let (source_in, speed) = match &tm {
                        None => (local_start - astart, Speed::default()),
                        Some(m) => {
                            let a0 = m.map(local_start);
                            let a1 = m.map(local_start + dur);
                            let inner: Vec<&(Time, Time)> = m.0.iter().filter(|p| p.0 > local_start && p.0 < local_start + dur).collect();
                            let rate = (a1 - a0).0 as f64 / dur.0.max(1) as f64;
                            let linear = inner.iter().all(|p| {
                                let expect = a0.0 as f64 + rate * (p.0 - local_start).0 as f64;
                                (p.1 .0 as f64 - expect).abs() < FLICKS_PER_SECOND as f64 / 1000.0
                            });
                            if linear {
                                if rate < 0.0 {
                                    (a1 - astart, Speed { rate: -rate, reverse: true, ..Speed::default() })
                                } else {
                                    (a0 - astart, Speed { rate, ..Speed::default() })
                                }
                            } else {
                                let mut keys = vec![RemapKey { t: Time::ZERO, source: Time::ZERO, interp: Interp::Linear }];
                                for p in inner {
                                    keys.push(RemapKey { t: p.0 - local_start, source: p.1 - a0, interp: Interp::Linear });
                                }
                                keys.push(RemapKey { t: dur, source: a1 - a0, interp: Interp::Linear });
                                (a0 - astart, Speed { rate: rate.abs(), remap: keys, ..Speed::default() })
                            }
                        }
                    };
                    let look = self.look(e, local_start, [0.0, 0.0]);
                    let link = (want_v && want_a).then(|| {
                        self.next_link += 1;
                        self.next_link
                    });
                    let base = XClip {
                        name: name.clone(),
                        start: seq_start,
                        duration: dur,
                        content: XContent::Media { media, source_in, speed: speed.clone(), stream: XStream::Video },
                        enabled: en,
                        link,
                        markers: Vec::new(),
                        look,
                        label: Label::None,
                        effects: Vec::new(),
                    };
                    if want_v {
                        let mut v = base.clone();
                        v.look.volume_db = None;
                        v.look.keys.volume_db.clear();
                        made.push((true, v));
                    }
                    if want_a {
                        let mut a = base.clone();
                        a.content = XContent::Media { media, source_in, speed: speed.clone(), stream: XStream::Audio(0) };
                        a.look = XLook { volume_db: base.look.volume_db, keys: XKeys { volume_db: base.look.keys.volume_db.clone(), ..XKeys::default() }, ..XLook::default() };
                        // J and L cuts: the audio runs over its own range of local time (and
                        // stays linked to the video, like a split edit in Razor).
                        if let (Some(a_start), Some(a_dur)) = (t_attr(e, "audioStart"), t_attr(e, "audioDuration")) {
                            if speed.is_normal() && a_dur > Time::ZERO {
                                a.start = shift + a_start;
                                a.duration = a_dur;
                                // Keys are in the element's time; the audio clip starts at audioStart.
                                a.look.keys.shift(a_start - local_start);
                                a.content = XContent::Media { media, source_in: a_start - astart, speed, stream: XStream::Audio(0) };
                            } else {
                                self.warn("split edits on retimed clips use the video's range for audio");
                            }
                        }
                        made.push((false, a));
                    }
                }
            }
            "title" => {
                let dur = duration.unwrap_or(Time::ZERO);
                let mut t = self.title(e);
                if let Some(rt) = Self::extras(e).get("title").and_then(|v| serde_json::from_value::<Title>(v.clone()).ok()) {
                    // Razor's own title, unless the text was changed in FCP.
                    let shown = if rt.style.uppercase { rt.text.to_uppercase() } else { rt.text.clone() };
                    if shown == t.text {
                        t = rt;
                    }
                }
                let ref_uid = e.attr("ref").and_then(|r| self.res.get(r)).and_then(|x| x.attr("uid")).unwrap_or("");
                if !ref_uid.ends_with("Basic Title.moti") {
                    let n = e.attr("ref").and_then(|r| self.res.get(r)).and_then(|x| x.attr("name")).unwrap_or("custom");
                    self.warn(format!("\"{n}\" titles imported as plain Razor titles with their text and style"));
                }
                let look = self.look(e, local_start, to_fcp_pos(t.position, self.tl.width, self.tl.height));
                let mut c = XClip::new(name.clone(), seq_start, dur, XContent::Title(t));
                c.enabled = en;
                c.look = look;
                made.push((true, c));
            }
            "gap" => {}
            "clip" | "sync-clip" => {
                let dur = duration.unwrap_or(Time::ZERO);
                if TimeMap::from(e).is_some() {
                    self.warn("speed changes on compound clip containers aren't imported");
                }
                let w = TimeRange::at(seq_start, dur);
                let w = window.and_then(|x| x.intersect(w)).unwrap_or(w);
                // Unnamed content (a clip's `video` and `audio`) takes the container's name.
                let here = Some(name.clone()).filter(|n| !n.is_empty()).or(self.inherit_name.clone());
                let outer = std::mem::replace(&mut self.inherit_name, here);
                for c in e.elements() {
                    if !CLIP_ITEMS.contains(&c.name.as_str()) || c.attr("lane").map(|l| l != "0").unwrap_or(false) {
                        continue;
                    }
                    if c.name == "spine" {
                        // The container's own storyline: its items' offsets are the
                        // container's local time.
                        self.spine(c, shift, lane, Some(w), main && lane == 0, en, true);
                    } else {
                        let off = t_attr(c, "offset").unwrap_or(Time::ZERO);
                        self.element(c, shift + off, lane, Some(w), main, en);
                    }
                }
                self.inherit_name = outer;
            }
            "ref-clip" => {
                let dur = duration.unwrap_or(Time::ZERO);
                let rid = e.attr("ref").unwrap_or("").to_string();
                match self.compound(&rid) {
                    Some(seq) => {
                        let comp = &self.tl.compounds[seq];
                        let (has_v, has_a) = (comp.video.iter().any(|t| !t.clips.is_empty()), comp.audio.iter().any(|t| !t.clips.is_empty()));
                        let tc = self.res.get(&rid).and_then(|m| m.child("sequence")).and_then(|s| t_attr(s, "tcStart")).unwrap_or(Time::ZERO);
                        let src = e.attr("srcEnable").unwrap_or("all");
                        let want_v = has_v && src != "audio" && lane >= 0;
                        let want_a = (has_a || !has_v) && src != "video" && (lane <= 0 || !want_v);
                        if TimeMap::from(e).is_some() {
                            self.warn("speed changes on compound clips aren't imported");
                        }
                        let look = self.look(e, local_start, [0.0, 0.0]);
                        let link = (want_v && want_a).then(|| {
                            self.next_link += 1;
                            self.next_link
                        });
                        let mut base = XClip::new(name.clone(), seq_start, dur, XContent::Nested { seq, source_in: local_start - tc });
                        base.enabled = en;
                        base.link = link;
                        if want_v {
                            let mut v = base.clone();
                            v.look = XLook { volume_db: None, keys: XKeys { volume_db: vec![], ..look.keys.clone() }, ..look.clone() };
                            made.push((true, v));
                        }
                        if want_a {
                            let mut a = base.clone();
                            a.look = XLook { volume_db: look.volume_db, keys: XKeys { volume_db: look.keys.volume_db.clone(), ..XKeys::default() }, ..XLook::default() };
                            if let (Some(a_start), Some(a_dur)) = (t_attr(e, "audioStart"), t_attr(e, "audioDuration")) {
                                a.start = shift + a_start;
                                a.duration = a_dur;
                                a.content = XContent::Nested { seq, source_in: a_start - tc };
                                a.look.keys.shift(a_start - local_start);
                            }
                            made.push((false, a));
                        }
                    }
                    None => self.warn("referenced media that isn't a compound clip was left out"),
                }
            }
            "mc-clip" => {
                let dur = duration.unwrap_or(Time::ZERO);
                let rid = e.attr("ref").unwrap_or("").to_string();
                match self.multicam(&rid) {
                    Some((mc, angle_ids, tc)) => {
                        let find = |id: &str| angle_ids.iter().position(|a| a == id).map(|i| i as u32);
                        let mut vid = None;
                        let mut aud = None;
                        let mut vsrc = None;
                        for s in e.children_named("mc-source") {
                            let Some(i) = s.attr("angleID").and_then(find) else { continue };
                            match s.attr("srcEnable").unwrap_or("all") {
                                "all" => {
                                    vid = vid.or(Some(i));
                                    aud = aud.or(Some(i));
                                    vsrc = vsrc.or(Some(s));
                                }
                                "video" => {
                                    vid = Some(i);
                                    vsrc = Some(s);
                                }
                                "audio" => aud = Some(i),
                                _ => {}
                            }
                        }
                        let src = e.attr("srcEnable").unwrap_or("all");
                        let want_v = vid.is_some() && src != "audio" && lane >= 0;
                        let want_a = aud.is_some() && src != "video";
                        let vlook = vsrc.map(|s| self.look(s, local_start, [0.0, 0.0])).unwrap_or_default();
                        let alook = self.look(e, local_start, [0.0, 0.0]);
                        let link = (want_v && want_a).then(|| {
                            self.next_link += 1;
                            self.next_link
                        });
                        let source_in = local_start - tc;
                        let angle = vid.or(aud).unwrap_or(0);
                        if want_v {
                            let mut v = XClip::new(name.clone(), seq_start, dur, XContent::Multicam { mc, source_in, angle, audio_angle: None });
                            v.enabled = en;
                            v.link = link;
                            v.look = XLook { volume_db: None, keys: XKeys { volume_db: vec![], ..vlook.keys.clone() }, ..vlook };
                            made.push((true, v));
                        }
                        if want_a {
                            let mut a = XClip::new(name.clone(), seq_start, dur, XContent::Multicam { mc, source_in, angle, audio_angle: aud });
                            a.enabled = en;
                            a.link = link;
                            a.look = XLook { volume_db: alook.volume_db, keys: XKeys { volume_db: alook.keys.volume_db.clone(), ..XKeys::default() }, ..XLook::default() };
                            made.push((false, a));
                        }
                    }
                    None => self.warn("a multicam clip without its multicam was left out"),
                }
            }
            "audition" => {
                if let Some(first) = e.elements().find(|c| CLIP_ITEMS.contains(&c.name.as_str())) {
                    let off = seq_start;
                    return self.element(first, off, lane, window, main, en);
                }
            }
            "spine" => {
                self.spine(e, seq_start, lane, window, false, en, false);
            }
            _ => {}
        }
        let dur = duration.unwrap_or(Time::ZERO);
        let x = Self::extras(e);
        let has_v = made.iter().any(|(v, _)| *v);
        for (video, c) in made.iter_mut() {
            self.apply_extras(c, &x, !*video && has_v, *video);
        }
        // Markers: sequence markers on the primary storyline, clip markers elsewhere.
        let mut ms = self.markers(e, local_start);
        if let Some(cols) = x.get("marker_colors").and_then(|v| serde_json::from_value::<Vec<Label>>(v.clone()).ok()) {
            if cols.len() == ms.len() {
                for (m, c) in ms.iter_mut().zip(cols) {
                    m.color = c;
                }
            }
        }
        if main && lane == 0 {
            // Razor says how many of them are the clip's own.
            let own = x.get("clip_markers").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let rest = if own > 0 && own <= ms.len() && !made.is_empty() { ms.split_off(own) } else { std::mem::take(&mut ms) };
            if !ms.is_empty() {
                made[0].1.markers = ms;
            }
            for mut m in rest {
                m.time += seq_start;
                self.tl.markers.push(m);
            }
        } else if let Some((_, c)) = made.iter_mut().next() {
            c.markers = ms;
        } else if !ms.is_empty() {
            for mut m in ms {
                m.time += seq_start;
                self.tl.markers.push(m);
            }
        }
        for (video, mut c) in made {
            if let Some(w) = window {
                if c.end() <= w.start || c.start >= w.end {
                    continue;
                }
                if c.start < w.start {
                    c.move_head(w.start - c.start);
                }
                if c.end() > w.end {
                    let d = c.end() - w.end;
                    c.move_tail(-d);
                }
                c.markers.retain(|m| m.time >= Time::ZERO && m.time < c.duration);
            }
            self.push(video, lane, c);
        }
        // Anchored (connected) items, in this element's local time.
        for c in e.elements() {
            let Some(l) = c.attr("lane").and_then(|l| l.parse::<i32>().ok()).filter(|l| *l != 0) else { continue };
            let off = t_attr(c, "offset").unwrap_or(Time::ZERO);
            if c.name == "caption" {
                let start = shift + off;
                let len = t_attr(c, "duration").unwrap_or(Time::ZERO);
                let text: Vec<String> = c.children_named("text").map(|t| t.text()).collect();
                if len > Time::ZERO && en && c.attr("enabled") != Some("0") {
                    self.cues.push((c.attr("role").unwrap_or("iTT?captionFormat=ITT.en").to_string(), if lane == 0 { l } else { lane + l }, start, start + len, text.join("\n")));
                }
                continue;
            }
            if !CLIP_ITEMS.contains(&c.name.as_str()) {
                continue;
            }
            let child_lane = if lane == 0 { l } else { lane + l };
            if c.name == "spine" {
                self.spine(c, shift + off, child_lane, window, false, en, false);
            } else {
                self.element(c, shift + off, child_lane, window, false, en);
            }
        }
        dur
    }

    /// A storyline. Its first item starts at `seq_start`.
    #[allow(clippy::too_many_arguments)]
    fn spine(&mut self, s: &'a Element, seq_start: Time, lane: i32, window: Option<TimeRange>, main: bool, enabled: bool, absolute: bool) {
        let items: Vec<&Element> = s.elements().filter(|c| CLIP_ITEMS.contains(&c.name.as_str()) || c.name == "transition").collect();
        // Children offsets are in the storyline's own time; place the first item at seq_start.
        let first_off = if absolute { Time::ZERO } else { items.iter().find(|c| c.name != "transition").and_then(|c| t_attr(c, "offset")).unwrap_or(Time::ZERO) };
        let origin = seq_start - first_off;
        let mut cursor = first_off;
        let mut prev_end: Option<Time> = None;
        let mut pending: Option<(Option<Time>, Time, (bool, bool), String)> = None;
        for c in items {
            if c.name == "transition" {
                let d = t_attr(c, "duration").unwrap_or(Time::ZERO);
                let has_audio = c.child("filter-audio").is_some();
                let has_video = c.child("filter-video").is_some() || !has_audio;
                // Razor writes its transition's name; anything else is a cross dissolve.
                let name = c.attr("name").unwrap_or("");
                let kind = registry::all()
                    .iter()
                    .find(|d| d.kind == registry::EffectKind::Transition && d.name.eq_ignore_ascii_case(name))
                    .map(|d| d.id.to_string())
                    .unwrap_or_else(|| "razor.transition.cross_dissolve".into());
                // Resolved against the next item: the cut is where it starts. A transition
                // after the last item (a fade out) is resolved below.
                pending = Some((t_attr(c, "offset").map(|o| origin + o), d, (has_video, has_audio), kind));
                continue;
            }
            let off = t_attr(c, "offset").unwrap_or(cursor);
            let start = origin + off;
            let dur = self.element(c, start, lane, window, main, enabled);
            if let Some((st, d, ha, kind)) = pending.take() {
                let cut = start;
                let st = st.unwrap_or(cut - Time(d.0 / 2));
                let before = (cut - st).max(Time::ZERO).min(d);
                self.pending_tr.push((lane, ha, XTransition { at: cut, before, after: d - before, kind }));
            }
            cursor = off + dur;
            prev_end = Some(start + dur);
        }
        if let (Some(pe), Some((st, d, ha, kind))) = (prev_end, pending) {
            let st = st.unwrap_or(pe - d);
            self.pending_tr.push((lane, ha, XTransition { at: pe, before: (pe - st).max(Time::ZERO), after: (d - (pe - st)).max(Time::ZERO), kind }));
        }
    }
}

/// Read every project in an FCPXML document.
pub fn read(text: &str, project: &Project, opts: &ImportOptions) -> Result<(Vec<Timeline>, Vec<String>)> {
    let root = parse(text)?;
    if root.name != "fcpxml" {
        bail!("not an FCPXML document (root is <{}>)", root.name);
    }
    let mut warnings = Vec::new();
    if let Some(v) = root.attr("version") {
        let minor: u32 = v.split('.').nth(1).and_then(|m| m.parse().ok()).unwrap_or(0);
        if minor < 8 {
            warnings.push(format!("FCPXML {v} is old; read as 1.10"));
        }
    }
    let mut res: HashMap<String, &Element> = HashMap::new();
    let mut styles: HashMap<String, &Element> = HashMap::new();
    if let Some(r) = root.child("resources") {
        for e in r.elements() {
            if let Some(id) = e.attr("id") {
                res.insert(id.to_string(), e);
            }
        }
    }
    let mut defs = Vec::new();
    root.descendants_named("text-style-def", &mut defs);
    for d in defs {
        if let Some(id) = d.attr("id") {
            styles.insert(id.to_string(), d);
        }
    }
    let mut projects = Vec::new();
    root.descendants_named("project", &mut projects);
    if projects.is_empty() {
        bail!("the FCPXML has no projects (timelines) in it");
    }
    let mut out = Vec::new();
    for p in projects {
        let Some(seq) = p.child("sequence") else { continue };
        let fmt = seq.attr("format").and_then(|f| res.get(f).copied());
        let named = fmt.and_then(|f| f.attr("name")).and_then(parse_format_name);
        let rate = opts
            .rate
            .or_else(|| fmt.and_then(|f| f.attr("frameDuration")).and_then(rate_from_frame_duration))
            .or(named.and_then(|n| n.2))
            .unwrap_or(project.settings.default_sequence.rate);
        let ds = &project.settings.default_sequence;
        let w = fmt.and_then(|f| f.attr("width")).and_then(|v| v.parse().ok()).or(named.map(|n| n.0)).unwrap_or(ds.width);
        let h = fmt.and_then(|f| f.attr("height")).and_then(|v| v.parse().ok()).or(named.map(|n| n.1)).unwrap_or(ds.height);
        let mut tl = Timeline::new(p.attr("name").unwrap_or("FCPXML"), w, h, rate);
        tl.sample_rate = match seq.attr("audioRate") {
            Some("32k") => 32000,
            Some("44.1k") => 44100,
            Some("88.2k") => 88200,
            Some("96k") => 96000,
            Some("176.4k") => 176400,
            Some("192k") => 192000,
            _ => 48000,
        };
        tl.channels = match seq.attr("audioLayout") {
            Some("mono") => 1,
            Some("surround") => 6,
            _ => 2,
        };
        tl.video.push(XTrack::new("V1"));
        tl.audio.push(XTrack::new("A1"));
        let mut r = Reader {
            project,
            cues: Vec::new(),
            compound_of: HashMap::new(),
            multicam_of: HashMap::new(),
            tl,
            res: res.clone(),
            assets: HashMap::new(),
            styles: styles.clone(),
            warnings: Vec::new(),
            next_link: 0,
            pending_tr: Vec::new(),
            inherit_name: None,
            opts,
        };
        let tc = t_attr(seq, "tcStart").unwrap_or(Time::ZERO);
        if let Some(sp) = seq.child("spine") {
            r.spine(sp, Time::ZERO, 0, None, true, true, true);
        }
        // The main storyline's offsets are sequence time from tcStart.
        r.finish_part(tc, seq_meta(seq));
        let tl = r.tl;
        warnings.extend(r.warnings);
        out.push(tl);
    }
    if out.is_empty() {
        return Err(anyhow!("no sequences found in the FCPXML projects"));
    }
    Ok((out, warnings))
}

/// Razor's sequence extras (caption track settings).
fn seq_meta(seq: &Element) -> serde_json::Value {
    seq.child("metadata")
        .and_then(|m| m.children_named("md").find(|d| d.attr("key") == Some(MD_SEQUENCE)))
        .and_then(|d| d.attr("value"))
        .and_then(|v| serde_json::from_str(v).ok())
        .unwrap_or(serde_json::Value::Null)
}

fn shift_all(tl: &mut Timeline, d: Time) {
    for t in tl.video.iter_mut().chain(tl.audio.iter_mut()) {
        for c in &mut t.clips {
            c.start += d;
        }
        for x in &mut t.transitions {
            x.at += d;
        }
    }
    for m in &mut tl.markers {
        m.time += d;
    }
}

/// Connected clips can overlap within a lane in FCP; Razor tracks can't. Move overlapping
/// clips up to the next free track.
fn spread_overlaps(tl: &mut Timeline) {
    for video in [true, false] {
        let list = if video { &mut tl.video } else { &mut tl.audio };
        let mut i = 0;
        while i < list.len() {
            list[i].clips.sort_by_key(|c| c.start);
            let mut keep: Vec<XClip> = Vec::new();
            let mut moved: Vec<XClip> = Vec::new();
            for c in std::mem::take(&mut list[i].clips) {
                if keep.last().map(|k| k.end() > c.start).unwrap_or(false) {
                    moved.push(c);
                } else {
                    keep.push(c);
                }
            }
            list[i].clips = keep;
            if !moved.is_empty() {
                if i + 1 >= list.len() {
                    let n = list.len() + 1;
                    list.push(XTrack::new(format!("{}{n}", if video { "V" } else { "A" })));
                }
                list[i + 1].clips.extend(moved);
            }
            i += 1;
        }
    }
}

pub fn import(text: &str, project: &mut Project, opts: &ImportOptions) -> Result<ImportReport> {
    let (tls, w) = read(text, project, opts)?;
    let mut rep = ImportReport { warnings: w, ..Default::default() };
    for tl in tls {
        rep.merge(tl.build(project, opts));
    }
    Ok(rep)
}
