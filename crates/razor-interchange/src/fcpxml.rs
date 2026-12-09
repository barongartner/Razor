//! FCPXML 1.10 (Final Cut Pro 10.6 and later, DaVinci Resolve 18 and later read it).
//!
//! Export: formats, assets with `media-rep` file URLs, a project whose spine holds V1 (gaps
//! fill the holes and run to the end of the longest track), cross dissolves on V1 cuts,
//! connected clips for V2 and up (positive lanes) and for audio that isn't V1's own (negative
//! lanes), markers, chapter markers and to-dos, speed and reverse through `timeMap`, titles as
//! Basic Titles with their text and style, and position, scale, rotation, crop, opacity and
//! volume where FCP has a matching adjustment. Element order follows the 1.10 DTD.
//!
//! Import reads the same things back from FCP, Resolve and Razor files, plus `clip`,
//! `sync-clip`, `video`/`audio`, `ref-clip` compound clips (flattened), auditions (active
//! pick) and connected storylines.
//!
//! Units: FCP positions are percent of the frame height from the center, y up; Razor's are
//! normalized from the top left. Rotation is counterclockwise in FCP and the other way in
//! Razor.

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
    [0.5 + p[0] / 100.0 / aspect, 0.5 - p[1] / 100.0]
}

fn pair(s: &str) -> Option<[f64; 2]> {
    let v: Vec<f64> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    (v.len() == 2).then(|| [v[0], v[1]])
}

struct Writer<'a> {
    tl: &'a Timeline,
    w: XmlWriter,
    asset_ids: Vec<String>,
    format_ids: HashMap<(u32, u32, Option<Rate>), String>,
    title_effect: Option<String>,
    dissolve_effect: Option<String>,
    next_style: u32,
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
    anchored: Vec<(i32, &'a XClip)>,
    markers: Vec<XMarker>,
}

impl<'a> Writer<'a> {
    fn warn(&mut self, s: impl Into<String>) {
        let s = s.into();
        if !self.warnings.contains(&s) {
            self.warnings.push(s);
        }
    }

    fn resources(&mut self) {
        let tl = self.tl;
        let mut next = 1;
        let mut id = || {
            let s = format!("r{next}");
            next += 1;
            s
        };
        self.w.open("resources", &[]);
        // Sequence format first.
        let seq_key = (tl.width, tl.height, Some(tl.rate));
        let sid = id();
        self.format_ids.insert(seq_key, sid.clone());
        let mut fmts: Vec<((u32, u32, Option<Rate>), String)> = vec![(seq_key, sid)];
        for m in &tl.media {
            if !m.has_video {
                continue;
            }
            let (w, h) = m.size.unwrap_or((tl.width, tl.height));
            let key = (w, h, if m.is_still() { None } else { Some(m.rate.unwrap_or(tl.rate)) });
            if !self.format_ids.contains_key(&key) {
                let i = id();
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
        for c in tl.video.iter().chain(tl.audio.iter()).flat_map(|t| t.clips.iter()) {
            if let (Some(m), Some((_, hi))) = (c.media(), c.source_extent()) {
                used[m] = used[m].max(hi + Time::from_secs(1.0));
            }
        }
        for (i, m) in tl.media.iter().enumerate() {
            let aid = id();
            let mut a: Vec<(&str, String)> = vec![("id", aid.clone()), ("name", crate::fileurl::file_stem(&m.name).to_string())];
            a.push(("start", rational(m.start_tc)));
            // Whole frames of the file's own rate (FCP wants frame-aligned times).
            let dur = if m.is_still() { Time::ZERO } else { m.duration.unwrap_or(used[i]).floor_frame(m.rate.unwrap_or(tl.rate)) };
            a.push(("duration", rational(dur)));
            a.push(("hasVideo", if m.has_video { "1" } else { "0" }.into()));
            if m.has_video {
                let (w, h) = m.size.unwrap_or((tl.width, tl.height));
                let key = (w, h, if m.is_still() { None } else { Some(m.rate.unwrap_or(tl.rate)) });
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
        let has_titles = tl.video.iter().flat_map(|t| t.clips.iter()).any(|c| matches!(c.content, XContent::Title(_)));
        if has_titles {
            let i = id();
            self.w.empty("effect", &[("id", &i), ("name", "Basic Title"), ("uid", BASIC_TITLE_UID)]);
            self.title_effect = Some(i);
        }
        if tl.video.first().map(|t| !t.transitions.is_empty()).unwrap_or(false) {
            let i = id();
            self.w.empty("effect", &[("id", &i), ("name", "Cross Dissolve"), ("uid", CROSS_DISSOLVE_UID)]);
            self.dissolve_effect = Some(i);
        }
        self.w.close();
    }

    fn markers(&mut self, ms: &[XMarker], local_zero: Time) {
        let one = self.tl.rate.frame_duration();
        for m in ms {
            let start = rational(local_zero + m.time);
            let dur = rational(if m.duration > Time::ZERO { m.duration } else { one });
            let mut a: Vec<(&str, String)> = vec![("start", start), ("duration", dur), ("value", m.name.clone())];
            if !m.note.is_empty() {
                a.push(("note", m.note.clone()));
            }
            let name = match m.kind {
                MarkerKind::Chapter => {
                    a.push(("posterOffset", "0s".into()));
                    "chapter-marker"
                }
                MarkerKind::Todo => {
                    a.push(("completed", "0".into()));
                    "marker"
                }
                _ => "marker",
            };
            let refs: Vec<(&str, &str)> = a.iter().map(|(k, v)| (*k, v.as_str())).collect();
            self.w.empty(name, &refs);
        }
    }

    fn adjustments(&mut self, look: &XLook, title_pos: Option<[f64; 2]>) {
        let (w, h) = (self.tl.width, self.tl.height);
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
        let mut pos = look.position.map(|p| to_fcp_pos(p, w, h));
        if let Some(tp) = title_pos {
            let t = to_fcp_pos(tp, w, h);
            let p = pos.unwrap_or([0.0, 0.0]);
            pos = Some([p[0] + t[0], p[1] + t[1]]);
        }
        let pos = pos.filter(|p| *p != [0.0, 0.0]);
        if pos.is_some() || look.scale.is_some() || look.rotation.is_some() {
            let mut a: Vec<(&str, String)> = Vec::new();
            if let Some(p) = pos {
                a.push(("position", format!("{} {}", f6(p[0]), f6(p[1]))));
            }
            if let Some(s) = look.scale {
                a.push(("scale", format!("{} {}", f6(s[0] / 100.0), f6(s[1] / 100.0))));
            }
            if let Some(r) = look.rotation {
                a.push(("rotation", f6(-r)));
            }
            let refs: Vec<(&str, &str)> = a.iter().map(|(k, v)| (*k, v.as_str())).collect();
            self.w.empty("adjust-transform", &refs);
        }
        if let Some(o) = look.opacity {
            self.w.empty("adjust-blend", &[("amount", &f6(o / 100.0))]);
        }
    }

    fn volume(&mut self, look: &XLook) {
        if let Some(v) = look.volume_db {
            self.w.empty("adjust-volume", &[("amount", &format!("{}dB", f6(v)))]);
        }
    }

    /// Write a clip element. `lane` is None for spine items. `anchor` gives the anchored
    /// children (only spine items have them). Returns nothing; writes into `self.w`.
    fn clip(&mut self, c: &XClip, audio_of: Option<&XClip>, lane: Option<i32>, offset: Time, anchored: &[(i32, &XClip)], markers: &[XMarker]) {
        let tl = self.tl;
        let lane_s = lane.map(|l| l.to_string());
        let mut a: Vec<(&str, String)> = Vec::new();
        let local_zero;
        match &c.content {
            XContent::Media { media, speed, stream, .. } => {
                let m = &tl.media[*media];
                let retimed = !speed.is_normal();
                // Local time of the first frame. Unretimed clips use the media time (FCP's
                // own convention); retimed ones anchor their time map there too.
                local_zero = c.source_at(Time::ZERO).unwrap() + m.start_tc;
                a.push(("ref", self.asset_ids[*media].clone()));
                if let Some(l) = &lane_s {
                    a.push(("lane", l.clone()));
                }
                a.push(("offset", rational(offset)));
                a.push(("name", c.name.clone()));
                a.push(("start", rational(local_zero)));
                a.push(("duration", rational(c.duration)));
                if !c.enabled {
                    a.push(("enabled", "0".into()));
                }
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
                    let (w, h) = m.size.unwrap_or((tl.width, tl.height));
                    let key = (w, h, if m.is_still() { None } else { Some(m.rate.unwrap_or(tl.rate)) });
                    a.push(("format", self.format_ids[&key].clone()));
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
                    self.adjustments(&c.look, None);
                }
                let vol = if let Some(ac) = audio_of { &ac.look } else { &c.look };
                if is_audio || audio_of.is_some() {
                    self.volume(vol);
                }
            }
            XContent::Title(t) => {
                local_zero = GENERATOR_START;
                a.push(("ref", self.title_effect.clone().unwrap()));
                if let Some(l) = &lane_s {
                    a.push(("lane", l.clone()));
                }
                a.push(("offset", rational(offset)));
                a.push(("name", c.name.clone()));
                a.push(("start", rational(local_zero)));
                a.push(("duration", rational(c.duration)));
                if !c.enabled {
                    a.push(("enabled", "0".into()));
                }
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
                let k = tl.height as f64 / 1080.0;
                let mut ta: Vec<(&str, String)> = vec![
                    ("font", st.font.clone()),
                    ("fontSize", f6(st.size * k)),
                    ("fontColor", color_attr(st.color)),
                    ("bold", if st.weight >= 600 { "1" } else { "0" }.into()),
                    ("italic", if st.italic { "1" } else { "0" }.into()),
                    ("alignment", match st.align { Align::Left => "left", Align::Center => "center", Align::Right => "right" }.into()),
                ];
                if let Some((col, width)) = st.stroke {
                    ta.push(("strokeColor", color_attr(col)));
                    ta.push(("strokeWidth", f6(width * k)));
                }
                if let Some(sh) = &st.shadow {
                    ta.push(("shadowColor", color_attr(sh.color)));
                    ta.push(("shadowBlurRadius", f6(sh.blur * k)));
                }
                if st.line_height != 1.0 {
                    ta.push(("lineSpacing", f6((st.line_height - 1.0) * st.size * k)));
                }
                if st.tracking != 0.0 {
                    ta.push(("kerning", f6(st.tracking)));
                }
                let refs: Vec<(&str, &str)> = ta.iter().map(|(k, v)| (*k, v.as_str())).collect();
                self.w.empty("text-style", &refs);
                self.w.close();
                self.adjustments(&c.look, Some(t.position));
            }
            XContent::Solid(_) | XContent::Other(_) => unreachable!("written as gaps"),
        }
        // Anchored items sit at this clip's local time (spine clips start at their offset).
        for (l, ac) in anchored {
            let off = local_zero + (ac.start - c.start);
            self.clip(ac, None, Some(*l), off, &[], &ac.markers);
        }
        self.markers(markers, local_zero);
        self.w.close();
    }

    fn spine(&mut self) {
        let tl = self.tl;
        let v1: Vec<&XClip> = tl.video.first().map(|t| t.clips.iter().collect()).unwrap_or_default();
        let end = tl.end();
        // A1 audio that is V1's own (same file, timing and link) rides inside the V1 clip.
        let mut integrated: HashMap<*const XClip, &XClip> = HashMap::new();
        let mut consumed: Vec<*const XClip> = Vec::new();
        if let Some(a1) = tl.audio.first() {
            for v in &v1 {
                let XContent::Media { media, source_in, speed, stream: XStream::Video } = &v.content else { continue };
                if v.link.is_none() {
                    continue;
                }
                // Same range, or a split edit (J/L cut) on an unretimed clip whose audio lines
                // up with its picture: FCP holds that as audioStart/audioDuration.
                if let Some(a) = a1.clips.iter().find(|a| {
                    let same = a.start == v.start && a.duration == v.duration;
                    let split_ok = speed.is_normal() && *source_in + (a.start - v.start) >= Time::ZERO;
                    a.link == v.link
                        && (same || split_ok)
                        && a.enabled == v.enabled
                        && matches!(&a.content, XContent::Media { media: m2, source_in: s2, speed: sp2, stream: XStream::Audio(0) }
                            if m2 == media && sp2 == speed && (if same { s2 == source_in } else { *s2 == *source_in + (a.start - v.start) }))
                }) {
                    integrated.insert(*v as *const XClip, a);
                    consumed.push(a as *const XClip);
                }
            }
        }
        // Spine elements: V1 clips with gaps between and after.
        let mut els: Vec<SpineEl> = Vec::new();
        let mut cursor = Time::ZERO;
        for c in &v1 {
            if c.start > cursor {
                els.push(SpineEl { offset: cursor, duration: c.start - cursor, start: GENERATOR_START, el: El::Gap, anchored: vec![], markers: vec![] });
            }
            let representable = matches!(c.content, XContent::Media { .. } | XContent::Title(_));
            if !representable {
                self.warn(format!("{} clips on V1 can't go in FCPXML; written as gaps", match &c.content { XContent::Solid(_) => "color matte".to_string(), XContent::Other(k) => k.clone(), _ => String::new() }));
                els.push(SpineEl { offset: c.start, duration: c.duration, start: GENERATOR_START, el: El::Gap, anchored: vec![], markers: c.markers.clone() });
            } else {
                let zero = match &c.content {
                    XContent::Media { media, .. } => c.source_at(Time::ZERO).unwrap() + tl.media[*media].start_tc,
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
        for m in &tl.markers {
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
        // Connected clips.
        let anchor = |els: &mut Vec<SpineEl<'a>>, lane: i32, c: &'a XClip, warn: &mut Vec<String>| {
            match els.iter_mut().find(|e| c.start >= e.offset && c.start < e.offset + e.duration) {
                Some(e) => e.anchored.push((lane, c)),
                None => match els.last_mut() {
                    Some(e) => e.anchored.push((lane, c)),
                    None => warn.push("a connected clip had nothing to attach to".into()),
                },
            }
        };
        let mut w = Vec::new();
        for (ti, t) in tl.video.iter().enumerate().skip(1) {
            for c in &t.clips {
                if matches!(c.content, XContent::Media { .. } | XContent::Title(_)) {
                    anchor(&mut els, ti as i32, c, &mut w);
                } else {
                    w.push(format!("color mattes and other generated clips on V{} left out of FCPXML", ti + 1));
                }
            }
            if !t.transitions.is_empty() {
                w.push(format!("transitions on V{} left out (FCPXML connected clips can't hold them)", ti + 1));
            }
        }
        for (ti, t) in tl.audio.iter().enumerate() {
            for c in &t.clips {
                if consumed.contains(&(c as *const XClip)) {
                    continue;
                }
                if matches!(c.content, XContent::Media { .. }) {
                    anchor(&mut els, -(ti as i32 + 1), c, &mut w);
                }
            }
            for x in &t.transitions {
                let on_v1 = ti == 0 && tl.video.first().map(|v| v.transitions.iter().any(|y| y.at == x.at)).unwrap_or(false);
                if !on_v1 {
                    w.push(format!("audio transitions on A{} left out (FCPXML only has transitions in the main storyline)", ti + 1));
                } else {
                    w.push("A1 crossfades under V1 dissolves are left to the dissolve".into());
                }
            }
        }
        for s in w {
            self.warn(s);
        }
        if tl.video.iter().chain(tl.audio.iter()).any(|t| !t.enabled) {
            self.warn("hidden and muted tracks are exported as normal (FCPXML has no track switches)");
        }

        let transitions: Vec<XTransition> = tl.video.first().map(|t| t.transitions.clone()).unwrap_or_default();
        if transitions.iter().any(|x| x.kind != "razor.transition.cross_dissolve") {
            self.warn("V1 transitions are written as Cross Dissolve");
        }
        self.w.open("spine", &[]);
        let mut ti = 0;
        for e in &els {
            while ti < transitions.len() && transitions[ti].at <= e.offset {
                self.transition(&transitions[ti]);
                ti += 1;
            }
            match &e.el {
                El::Gap => {
                    let (o, d, s) = (rational(e.offset), rational(e.duration), rational(e.start));
                    self.w.open("gap", &[("name", "Gap"), ("offset", &o), ("start", &s), ("duration", &d)]);
                    for (l, ac) in &e.anchored {
                        let off = e.start + (ac.start - e.offset);
                        self.clip(ac, None, Some(*l), off, &[], &ac.markers);
                    }
                    self.markers(&e.markers, e.start);
                    self.w.close();
                }
                El::Clip(c, audio) => {
                    let anchored = e.anchored.clone();
                    self.clip(c, *audio, None, e.offset, &anchored, &e.markers);
                }
            }
        }
        while ti < transitions.len() {
            self.transition(&transitions[ti]);
            ti += 1;
        }
        self.w.close();
    }

    fn transition(&mut self, x: &XTransition) {
        let (o, d) = (rational(x.at - x.before), rational(x.duration()));
        self.w.open("transition", &[("name", "Cross Dissolve"), ("offset", &o), ("duration", &d)]);
        if let Some(id) = self.dissolve_effect.clone() {
            self.w.empty("filter-video", &[("ref", &id), ("name", "Cross Dissolve")]);
        }
        self.w.close();
    }
}

/// Write a timeline as FCPXML.
pub fn write(tl: &Timeline, opts: &FcpxmlOptions) -> Exported {
    let mut t = tl.clone();
    t.sort();
    t.center_transitions();
    let mut wr = Writer {
        tl: &t,
        w: XmlWriter::new(),
        asset_ids: Vec::new(),
        format_ids: HashMap::new(),
        title_effect: None,
        dissolve_effect: None,
        next_style: 0,
        warnings: Vec::new(),
    };
    wr.w.declaration(Some("fcpxml"));
    wr.w.open("fcpxml", &[("version", &opts.version)]);
    wr.resources();
    wr.w.open("library", &[]);
    wr.w.open("event", &[("name", &opts.event_name)]);
    wr.w.open("project", &[("name", &t.name)]);
    let fid = wr.format_ids[&(t.width, t.height, Some(t.rate))].clone();
    let dur = rational(t.end());
    let tcf = if can_drop(t.rate) { "DF" } else { "NDF" };
    let layout = match t.channels {
        1 => "mono",
        2 => "stereo",
        _ => "surround",
    };
    let ar = match t.sample_rate {
        32000 => "32k",
        44100 => "44.1k",
        88200 => "88.2k",
        96000 => "96k",
        176400 => "176.4k",
        192000 => "192k",
        _ => "48k",
    };
    wr.w.open("sequence", &[("format", &fid), ("duration", &dur), ("tcStart", "0s"), ("tcFormat", tcf), ("audioLayout", layout), ("audioRate", ar)]);
    wr.spine();
    let warnings = wr.warnings;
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
    tl: Timeline,
    res: HashMap<String, &'a Element>,
    assets: HashMap<String, Asset>,
    styles: HashMap<String, &'a Element>,
    warnings: Vec<String>,
    next_link: u32,
    pending_tr: Vec<(i32, bool, XTransition)>,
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

    fn look(&self, e: &Element) -> XLook {
        let (w, h) = (self.tl.width, self.tl.height);
        let mut l = XLook::default();
        if let Some(t) = e.child("adjust-transform").filter(|t| t.attr("enabled") != Some("0")) {
            if let Some(p) = t.attr("position").and_then(pair).filter(|p| *p != [0.0, 0.0]) {
                l.position = Some(from_fcp_pos(p, w, h));
            }
            if let Some(s) = t.attr("scale").and_then(pair).filter(|s| *s != [1.0, 1.0]) {
                l.scale = Some([s[0] * 100.0, s[1] * 100.0]);
            }
            if let Some(r) = t.attr("rotation").and_then(|r| r.parse::<f64>().ok()).filter(|r| *r != 0.0) {
                l.rotation = Some(-r);
            }
        }
        if let Some(b) = e.child("adjust-blend") {
            if let Some(a) = b.attr("amount").and_then(|v| v.parse::<f64>().ok()).filter(|a| *a != 1.0) {
                l.opacity = Some(a * 100.0);
            }
        }
        if let Some(v) = e.child("adjust-volume") {
            if let Some(db) = v.attr("amount").map(|a| a.trim_end_matches("dB").trim()).and_then(|a| a.parse::<f64>().ok()).filter(|d| *d != 0.0) {
                l.volume_db = Some(db);
            }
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
                if self.res.get(&r).map(|x| x.name == "effect").unwrap_or(false) {
                    self.warn("generators (video elements pointing at effects) aren't imported");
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
                    let look = self.look(e);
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
                    };
                    if want_v {
                        let mut v = base.clone();
                        v.look.volume_db = None;
                        made.push((true, v));
                    }
                    if want_a {
                        let mut a = base.clone();
                        a.content = XContent::Media { media, source_in, speed: speed.clone(), stream: XStream::Audio(0) };
                        a.look = XLook { volume_db: base.look.volume_db, ..XLook::default() };
                        // J and L cuts: the audio runs over its own range of local time (and
                        // stays linked to the video, like a split edit in Razor).
                        if let (Some(a_start), Some(a_dur)) = (t_attr(e, "audioStart"), t_attr(e, "audioDuration")) {
                            if speed.is_normal() && a_dur > Time::ZERO {
                                a.start = shift + a_start;
                                a.duration = a_dur;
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
                let t = self.title(e);
                let mut look = self.look(e);
                look.position = None;
                made.push((true, XClip { name: name.clone(), start: seq_start, duration: dur, content: XContent::Title(t), enabled: en, link: None, markers: Vec::new(), look, label: Label::None }));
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
                let w = TimeRange::at(seq_start, dur);
                let w = window.and_then(|x| x.intersect(w)).unwrap_or(w);
                let media = e.attr("ref").and_then(|r| self.res.get(r).copied());
                match media.and_then(|m| m.child("sequence")) {
                    Some(sq) => {
                        self.warn("compound clips are flattened into the sequence");
                        // The ref-clip's local time is the compound's own sequence time.
                        if let Some(sp) = sq.child("spine") {
                            self.spine(sp, shift, lane, Some(w), false, en, true);
                        }
                    }
                    None => self.warn("multicam and other referenced media aren't imported"),
                }
            }
            "mc-clip" => self.warn("multicam clips aren't imported (left as gaps)"),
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
        // Markers: sequence markers on the primary storyline, clip markers elsewhere.
        let ms = self.markers(e, local_start);
        if main && lane == 0 {
            for mut m in ms {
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
            if !CLIP_ITEMS.contains(&c.name.as_str()) {
                continue;
            }
            let off = t_attr(c, "offset").unwrap_or(Time::ZERO);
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
        let mut pending: Option<(Option<Time>, Time, bool)> = None;
        for c in items {
            if c.name == "transition" {
                let d = t_attr(c, "duration").unwrap_or(Time::ZERO);
                let has_audio = c.child("filter-audio").is_some();
                // Resolved against the next item: the cut is where it starts. A transition
                // after the last item (a fade out) is resolved below.
                pending = Some((t_attr(c, "offset").map(|o| origin + o), d, has_audio));
                continue;
            }
            let off = t_attr(c, "offset").unwrap_or(cursor);
            let start = origin + off;
            let dur = self.element(c, start, lane, window, main, enabled);
            if let Some((st, d, ha)) = pending.take() {
                let cut = start;
                let st = st.unwrap_or(cut - Time(d.0 / 2));
                let before = (cut - st).max(Time::ZERO).min(d);
                self.pending_tr.push((lane, ha, XTransition { at: cut, before, after: d - before, kind: "razor.transition.cross_dissolve".into() }));
            }
            cursor = off + dur;
            prev_end = Some(start + dur);
        }
        if let (Some(pe), Some((st, d, ha))) = (prev_end, pending) {
            let st = st.unwrap_or(pe - d);
            self.pending_tr.push((lane, ha, XTransition { at: pe, before: (pe - st).max(Time::ZERO), after: (d - (pe - st)).max(Time::ZERO), kind: "razor.transition.cross_dissolve".into() }));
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
        let mut r = Reader { tl, res: res.clone(), assets: HashMap::new(), styles: styles.clone(), warnings: Vec::new(), next_link: 0, pending_tr: Vec::new(), inherit_name: None, opts };
        let tc = t_attr(seq, "tcStart").unwrap_or(Time::ZERO);
        if let Some(sp) = seq.child("spine") {
            r.spine(sp, Time::ZERO, 0, None, true, true, true);
            // The main storyline's offsets are sequence time from tcStart.
            if tc != Time::ZERO {
                shift_all(&mut r.tl, -tc);
                for x in &mut r.pending_tr {
                    x.2.at -= tc;
                }
            }
        }
        let mut tl = r.tl;
        // Storyline transitions: video on the lane's track; FCP's audio crossfade too when the
        // transition carries one.
        for (lane, audio, x) in std::mem::take(&mut r.pending_tr) {
            let vi = lane.max(0) as usize;
            if let Some(t) = tl.video.get_mut(vi) {
                let (o, i) = t.sides(x.at);
                if o.is_some() || i.is_some() {
                    t.transitions.push(x.clone());
                }
            }
            if audio {
                let ai = if lane >= 0 { lane as usize } else { (-lane - 1) as usize };
                if let Some(t) = tl.audio.get_mut(ai) {
                    let (o, i) = t.sides(x.at);
                    if o.is_some() || i.is_some() {
                        t.transitions.push(XTransition { kind: "razor.transition.audio_crossfade".into(), ..x });
                    }
                }
            }
        }
        spread_overlaps(&mut tl);
        tl.sort();
        tl.auto_link();
        warnings.extend(r.warnings);
        out.push(tl);
    }
    if out.is_empty() {
        return Err(anyhow!("no sequences found in the FCPXML projects"));
    }
    Ok((out, warnings))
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
        let mut r = tl.build(project, opts);
        rep.sequences.append(&mut r.sequences);
        rep.media_added.append(&mut r.media_added);
        rep.media_reused.append(&mut r.media_reused);
        rep.missing.append(&mut r.missing);
        rep.unprobed.append(&mut r.unprobed);
        rep.warnings.append(&mut r.warnings);
    }
    Ok(rep)
}
