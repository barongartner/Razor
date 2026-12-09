//! OpenTimelineIO JSON (`.otio`): Timeline, Stack, Track, Clip, Gap, Transition, Marker,
//! ExternalReference, GeneratorReference, LinearTimeWarp and FreezeFrame, RationalTime at the
//! sequence rate.
//!
//! Conventions (the same ones OTIO's CMX adapter uses): a clip's `source_range` starts at the
//! media time of its first frame (media timecode included) and lasts as long as the clip is on
//! the timeline; a time warp effect says how fast it plays. Transitions sit between items and
//! take no time; `in_offset` reaches back into the outgoing item, `out_offset` forward into the
//! incoming one. Nested sequences are Stacks inside tracks (OTIO's own way to nest): the
//! nested sequence's video tracks under a video track, its audio tracks under an audio track,
//! trimmed by the Stack's `source_range`. Multicam clips are written as their active angle.
//!
//! Things OTIO has no field for ride along in `metadata.razor`, so a Razor round trip is exact
//! and other apps just ignore them: each clip's whole effect stack (keyframes, masks and all),
//! look keyframes, speed ramps, marker kinds and colors, labels, links, titles, generators,
//! shapes, adjustment layers, the multicam behind a multicam clip, the nested sequence's
//! settings, and the caption tracks.

use crate::fileurl::{path_to_url, url_to_path};
use crate::model::*;
use anyhow::{anyhow, bail, Result};
use razor_core::*;
use serde_json::{json, Map, Value as J};

fn rate_f(r: Rate) -> f64 {
    r.num as f64 / r.den as f64
}

fn rt(t: Time, r: Rate) -> J {
    let f = t.frame(r);
    let value = if Time::from_frames(f, r) == t {
        f as f64
    } else {
        t.0 as f64 * r.num as f64 / (FLICKS_PER_SECOND as f64 * r.den as f64)
    };
    json!({"OTIO_SCHEMA": "RationalTime.1", "rate": rate_f(r), "value": value})
}

fn trange(start: Time, dur: Time, r_start: Rate, r_dur: Rate) -> J {
    json!({"OTIO_SCHEMA": "TimeRange.1", "start_time": rt(start, r_start), "duration": rt(dur, r_dur)})
}

fn label_name(l: Label) -> &'static str {
    match l {
        Label::None => "none",
        Label::Red => "red",
        Label::Orange => "orange",
        Label::Yellow => "yellow",
        Label::Green => "green",
        Label::Cyan => "cyan",
        Label::Blue => "blue",
        Label::Purple => "purple",
        Label::Pink => "pink",
        Label::Gray => "gray",
    }
}

fn label_from(s: &str) -> Label {
    match s.to_ascii_lowercase().as_str() {
        "red" => Label::Red,
        "orange" => Label::Orange,
        "yellow" => Label::Yellow,
        "green" => Label::Green,
        "cyan" => Label::Cyan,
        "blue" => Label::Blue,
        "purple" | "magenta" | "violet" => Label::Purple,
        "pink" => Label::Pink,
        "gray" | "grey" | "white" | "black" => Label::Gray,
        _ => Label::None,
    }
}

fn otio_color(l: Label) -> &'static str {
    match l {
        Label::None | Label::Red => "RED",
        Label::Orange => "ORANGE",
        Label::Yellow => "YELLOW",
        Label::Green => "GREEN",
        Label::Cyan => "CYAN",
        Label::Blue => "BLUE",
        Label::Purple => "PURPLE",
        Label::Pink => "PINK",
        Label::Gray => "WHITE",
    }
}

fn marker_kind_name(k: MarkerKind) -> &'static str {
    match k {
        MarkerKind::Standard => "standard",
        MarkerKind::Chapter => "chapter",
        MarkerKind::Todo => "todo",
        MarkerKind::Beat => "beat",
    }
}

fn marker_kind_from(s: &str) -> MarkerKind {
    match s {
        "chapter" => MarkerKind::Chapter,
        "todo" => MarkerKind::Todo,
        "beat" => MarkerKind::Beat,
        _ => MarkerKind::Standard,
    }
}

fn marker_json(m: &XMarker, offset: Time, r: Rate) -> J {
    json!({
        "OTIO_SCHEMA": "Marker.2",
        "name": m.name,
        "comment": m.note,
        "color": otio_color(m.color),
        "marked_range": trange(m.time + offset, m.duration, r, r),
        "metadata": {"razor": {"kind": marker_kind_name(m.kind), "color": label_name(m.color)}},
    })
}

fn keys_json<T: serde::Serialize>(keys: &[XKey<T>]) -> J {
    J::Array(keys.iter().map(|k| json!({"t": k.t.0, "v": k.v, "interp": k.interp})).collect())
}

fn look_json(l: &XLook) -> J {
    let mut m = Map::new();
    if let Some(v) = l.opacity {
        m.insert("opacity".into(), json!(v));
    }
    if let Some(v) = l.position {
        m.insert("position".into(), json!(v));
    }
    if let Some(v) = l.scale {
        m.insert("scale".into(), json!(v));
    }
    if let Some(v) = l.rotation {
        m.insert("rotation".into(), json!(v));
    }
    if let Some(v) = l.crop {
        m.insert("crop".into(), json!(v));
    }
    if let Some(v) = &l.fit {
        m.insert("fit".into(), json!(v));
    }
    if let Some(v) = l.volume_db {
        m.insert("volume_db".into(), json!(v));
    }
    let k = &l.keys;
    if !k.is_empty() {
        m.insert(
            "keys".into(),
            json!({
                "opacity": keys_json(&k.opacity),
                "position": keys_json(&k.position),
                "scale": keys_json(&k.scale),
                "rotation": keys_json(&k.rotation),
                "volume_db": keys_json(&k.volume_db),
            }),
        );
    }
    J::Object(m)
}

fn keys_from<T: serde::de::DeserializeOwned>(j: Option<&J>) -> Vec<XKey<T>> {
    j.and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|k| {
            Some(XKey {
                t: Time(k.get("t")?.as_i64()?),
                v: serde_json::from_value(k.get("v")?.clone()).ok()?,
                interp: k.get("interp").and_then(|i| serde_json::from_value(i.clone()).ok()).unwrap_or_default(),
            })
        })
        .collect()
}

fn look_from(j: &J) -> XLook {
    let f = |k: &str| j.get(k).and_then(|v| v.as_f64());
    let v2 = |k: &str| j.get(k).and_then(|v| serde_json::from_value::<[f64; 2]>(v.clone()).ok());
    let k = j.get("keys");
    let g = |n: &str| k.and_then(|k| k.get(n));
    XLook {
        opacity: f("opacity"),
        position: v2("position"),
        scale: v2("scale"),
        rotation: f("rotation"),
        crop: j.get("crop").and_then(|v| serde_json::from_value::<[f64; 4]>(v.clone()).ok()),
        fit: j.get("fit").and_then(|v| v.as_str()).map(str::to_string),
        volume_db: f("volume_db"),
        keys: XKeys { opacity: keys_from(g("opacity")), position: keys_from(g("position")), scale: keys_from(g("scale")), rotation: keys_from(g("rotation")), volume_db: keys_from(g("volume_db")) },
    }
}

fn gap(d: Time, r: Rate) -> J {
    json!({
        "OTIO_SCHEMA": "Gap.1",
        "name": "",
        "source_range": trange(Time::ZERO, d, r, r),
        "effects": [],
        "markers": [],
        "enabled": true,
        "metadata": {},
    })
}

fn media_ref(m: &XMedia, r: Rate) -> J {
    let mr = m.rate.unwrap_or(r);
    let avail = match m.duration {
        Some(d) if d < Time::MAX => trange(m.start_tc, d, mr, mr),
        _ => J::Null,
    };
    json!({
        "OTIO_SCHEMA": "ExternalReference.1",
        "name": m.name,
        "target_url": path_to_url(&m.path),
        "available_range": avail,
        "available_image_bounds": J::Null,
        "metadata": {"razor": {
            "kind": match m.kind { MediaKind::Video => "video", MediaKind::Audio => "audio", MediaKind::Image => "image" },
            "has_video": m.has_video,
            "audio_channels": m.audio_channels,
            "audio_rate": m.audio_rate,
            "audio_streams": m.audio_streams,
            "size": m.size,
        }},
    })
}

fn generator_ref(name: &str, kind: &str, params: J) -> J {
    json!({
        "OTIO_SCHEMA": "GeneratorReference.1",
        "name": name,
        "generator_kind": kind,
        "parameters": params,
        "available_range": J::Null,
        "available_image_bounds": J::Null,
        "metadata": {},
    })
}

/// Everything Razor knows about a clip that OTIO has no field for.
fn clip_meta(c: &XClip) -> Map<String, J> {
    let mut razor = Map::new();
    razor.insert("look".into(), look_json(&c.look));
    razor.insert("label".into(), json!(label_name(c.label)));
    if let Some(l) = c.link {
        razor.insert("link".into(), json!(l));
    }
    if !c.effects.is_empty() {
        razor.insert("effects".into(), serde_json::to_value(&c.effects).unwrap());
    }
    razor
}

/// The active angle of a multicam clip as a plain media clip.
fn active_angle(tl: &Timeline, c: &XClip, video: bool) -> Option<XClip> {
    let XContent::Multicam { mc, source_in, angle, audio_angle } = c.content else { return None };
    let a = if video { angle } else { audio_angle.unwrap_or(angle) };
    let ang = tl.multicams.get(mc)?.angles.get(a as usize)?;
    let mut x = c.clone();
    x.content = XContent::Media { media: ang.media, source_in: source_in + ang.offset, speed: Speed::default(), stream: if video { XStream::Video } else { XStream::Audio(0) } };
    Some(x)
}

struct OW<'a> {
    /// Top timeline (media, compounds, multicams).
    root: &'a Timeline,
    warnings: Vec<String>,
}

impl OW<'_> {
    fn warn(&mut self, s: String) {
        if !self.warnings.contains(&s) {
            self.warnings.push(s);
        }
    }

    fn clip_json(&mut self, r: Rate, c: &XClip, video: bool) -> J {
        let tl = self.root;
        let mut razor = clip_meta(c);
        let flat;
        let c = match &c.content {
            XContent::Multicam { mc, source_in, angle, audio_angle } => {
                razor.insert("multicam".into(), json!({"index": mc, "source_in": source_in.0, "angle": angle, "audio_angle": audio_angle}));
                match active_angle(tl, c, video) {
                    Some(x) => {
                        flat = x;
                        &flat
                    }
                    None => c,
                }
            }
            _ => c,
        };
        let (source_range, mref, effects) = match &c.content {
            XContent::Media { media, speed, stream, .. } => {
                let m = &tl.media[*media];
                let mr = m.rate.unwrap_or(r);
                let first = c.source_at(Time::ZERO).unwrap() + m.start_tc;
                let mut effects = Vec::new();
                let sr = c.signed_rate();
                if speed.rate == 0.0 && speed.remap.is_empty() {
                    effects.push(json!({"OTIO_SCHEMA": "FreezeFrame.1", "name": "", "effect_name": "FreezeFrame", "time_scalar": 0.0, "metadata": {}}));
                } else if (sr - 1.0).abs() > 1e-12 {
                    effects.push(json!({"OTIO_SCHEMA": "LinearTimeWarp.1", "name": "", "effect_name": "LinearTimeWarp", "time_scalar": sr, "metadata": {}}));
                }
                if !speed.remap.is_empty() {
                    self.warn("speed ramps are written as their average speed (exact ramp kept in metadata for Razor)".into());
                }
                razor.insert("speed".into(), serde_json::to_value(speed).unwrap());
                if let XStream::Audio(n) = stream {
                    razor.insert("audio_stream".into(), json!(n));
                }
                (trange(first, c.duration, mr, r), media_ref(m, r), effects)
            }
            XContent::Title(t) => {
                razor.insert("title".into(), serde_json::to_value(t).unwrap());
                (trange(Time::ZERO, c.duration, r, r), generator_ref("Title", "Title", json!({"text": t.text})), Vec::new())
            }
            XContent::Solid(col) => (trange(Time::ZERO, c.duration, r, r), generator_ref("Solid Color", "SolidColor", json!({"color": col.to_hex()})), Vec::new()),
            XContent::Generator(e) => {
                razor.insert("generator".into(), serde_json::to_value(e).unwrap());
                let params: Map<String, J> = e.params.iter().map(|(k, p)| (k.clone(), serde_json::to_value(&p.value).unwrap())).collect();
                let name = registry::get(&e.kind).map(|d| d.name).unwrap_or("Generator");
                (trange(Time::ZERO, c.duration, r, r), generator_ref(name, &e.kind, J::Object(params)), Vec::new())
            }
            XContent::Shape(sh) => {
                razor.insert("shape".into(), serde_json::to_value(sh).unwrap());
                (trange(Time::ZERO, c.duration, r, r), generator_ref("Shape", "Shape", J::Object(Map::new())), Vec::new())
            }
            XContent::Adjustment => {
                razor.insert("adjustment".into(), json!(true));
                (trange(Time::ZERO, c.duration, r, r), generator_ref("Adjustment Layer", "AdjustmentLayer", J::Object(Map::new())), Vec::new())
            }
            XContent::Nested { .. } | XContent::Multicam { .. } | XContent::Other(_) => unreachable!("handled by the track"),
        };
        let marker_zero = c.source_at(Time::ZERO).map(|s| s + c.media().map(|i| tl.media[i].start_tc).unwrap_or(Time::ZERO)).unwrap_or(Time::ZERO);
        json!({
            "OTIO_SCHEMA": "Clip.2",
            "name": c.name,
            "source_range": source_range,
            "effects": effects,
            "markers": c.markers.iter().map(|m| marker_json(m, marker_zero, r)).collect::<Vec<_>>(),
            "enabled": c.enabled,
            "media_references": {"DEFAULT_MEDIA": mref},
            "active_media_reference_key": "DEFAULT_MEDIA",
            "metadata": {"razor": J::Object(razor)},
        })
    }

    /// A nested clip: a Stack holding the compound's tracks of this kind, trimmed by its
    /// source range (OTIO's own way to nest).
    fn stack_json(&mut self, c: &XClip, seq: usize, source_in: Time, video: bool) -> J {
        let comp = &self.root.compounds[seq];
        let cr = comp.rate;
        let mut tracks = Vec::new();
        for t in if video { &comp.video } else { &comp.audio } {
            tracks.push(self.track_json(cr, t, if video { "Video" } else { "Audio" }));
        }
        let mut razor = clip_meta(c);
        razor.insert(
            "compound".into(),
            json!({
                "index": seq, "name": comp.name, "width": comp.width, "height": comp.height,
                "rate": [cr.num, cr.den], "sample_rate": comp.sample_rate, "channels": comp.channels,
                "markers": comp.markers.iter().map(|m| marker_json(m, Time::ZERO, cr)).collect::<Vec<_>>(),
                "captions": serde_json::to_value(&comp.captions).unwrap(),
            }),
        );
        json!({
            "OTIO_SCHEMA": "Stack.1",
            "name": c.name,
            "children": tracks,
            "source_range": trange(source_in, c.duration, cr, cr),
            "effects": [],
            "markers": c.markers.iter().map(|m| marker_json(m, source_in, cr)).collect::<Vec<_>>(),
            "enabled": c.enabled,
            "metadata": {"razor": J::Object(razor)},
        })
    }

    fn track_json(&mut self, r: Rate, t: &XTrack, kind: &str) -> J {
        let video = kind == "Video";
        let mut children = Vec::new();
        let mut cursor = Time::ZERO;
        let mut ti = 0;
        let push_transitions_upto = |at: Time, ti: &mut usize, children: &mut Vec<J>| {
            while *ti < t.transitions.len() && t.transitions[*ti].at <= at {
                let x = &t.transitions[*ti];
                if x.at == at {
                    let ty = if x.kind == "razor.transition.cross_dissolve" || x.kind == "razor.transition.audio_crossfade" { "SMPTE_Dissolve" } else { "Custom_Transition" };
                    children.push(json!({
                        "OTIO_SCHEMA": "Transition.1",
                        "name": "",
                        "transition_type": ty,
                        "in_offset": rt(x.before, r),
                        "out_offset": rt(x.after, r),
                        "metadata": {"razor": {"kind": x.kind}},
                    }));
                }
                *ti += 1;
            }
        };
        for c in &t.clips {
            // Transitions on the previous clip's tail come before any gap.
            push_transitions_upto(cursor, &mut ti, &mut children);
            if c.start > cursor {
                children.push(gap(c.start - cursor, r));
            }
            push_transitions_upto(c.start, &mut ti, &mut children);
            match &c.content {
                XContent::Other(k) => {
                    self.warn(format!("{k} clips can't go in OTIO; written as gaps"));
                    children.push(gap(c.duration, r));
                }
                XContent::Nested { seq, source_in } => children.push(self.stack_json(c, *seq, *source_in, video)),
                _ => children.push(self.clip_json(r, c, video)),
            }
            cursor = c.end();
        }
        push_transitions_upto(Time::MAX, &mut ti, &mut children);
        json!({
            "OTIO_SCHEMA": "Track.1",
            "name": t.name,
            "kind": kind,
            "children": children,
            "source_range": J::Null,
            "effects": [],
            "markers": [],
            "enabled": t.enabled,
            "metadata": {"razor": {"locked": t.locked}},
        })
    }
}

/// Write a timeline as OTIO JSON. Plain OTIO readers see clips, gaps, transitions, markers,
/// speed, nested Stacks and generator references; Razor's own extras (effect stacks and
/// keyframes, titles, multicams, captions, labels, links) ride in `metadata.razor`.
pub fn write(tl: &Timeline) -> Exported {
    let r = tl.rate;
    let mut w = OW { root: tl, warnings: lossy_warnings(tl, Caps { keys: true, effects: true, captions: true, all_params: true }) };
    let mut tracks = Vec::new();
    for t in &tl.video {
        tracks.push(w.track_json(r, t, "Video"));
    }
    for t in &tl.audio {
        tracks.push(w.track_json(r, t, "Audio"));
    }
    let multicams: Vec<J> = tl
        .multicams
        .iter()
        .map(|m| {
            json!({
                "name": m.name,
                "duration": m.duration.0,
                "angles": m.angles.iter().map(|a| json!({"name": a.name, "offset": a.offset.0, "media": media_ref(&tl.media[a.media], r)})).collect::<Vec<_>>(),
            })
        })
        .collect();
    let doc = json!({
        "OTIO_SCHEMA": "Timeline.1",
        "name": tl.name,
        "global_start_time": rt(Time::ZERO, r),
        "metadata": {"razor": {
            "width": tl.width, "height": tl.height,
            "rate": [tl.rate.num, tl.rate.den],
            "sample_rate": tl.sample_rate, "channels": tl.channels,
            "captions": serde_json::to_value(&tl.captions).unwrap(),
            "multicams": multicams,
        }},
        "tracks": {
            "OTIO_SCHEMA": "Stack.1",
            "name": "tracks",
            "children": tracks,
            "source_range": J::Null,
            "effects": [],
            "markers": tl.markers.iter().map(|m| marker_json(m, Time::ZERO, r)).collect::<Vec<_>>(),
            "enabled": true,
            "metadata": {},
        },
    });
    Exported { text: serde_json::to_string_pretty(&doc).unwrap(), warnings: w.warnings }
}

pub fn export(project: &Project, seq: SequenceId) -> Result<Exported> {
    let (tl, mut w) = Timeline::from_sequence(project, seq)?;
    let mut out = write(&tl);
    w.append(&mut out.warnings);
    out.warnings = w;
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Reading.

fn schema(j: &J) -> (&str, u32) {
    let s = j.get("OTIO_SCHEMA").and_then(|v| v.as_str()).unwrap_or("");
    match s.rsplit_once('.') {
        Some((n, v)) => (n, v.parse().unwrap_or(1)),
        None => (s, 1),
    }
}

fn read_rt(j: &J) -> Option<(Time, Rate)> {
    let rate = j.get("rate")?.as_f64()?;
    let value = j.get("value")?.as_f64()?;
    if !(rate > 0.0) {
        return None;
    }
    if !value.is_finite() || !rate.is_finite() || (value / rate).abs() > crate::timecode::MAX_DOC_TIME.secs() {
        return None;
    }
    let r = Rate::from_f64(rate);
    let t = if value.fract() == 0.0 && (r.fps() - rate).abs() < 1e-6 {
        Time::from_frames(value as i64, r)
    } else {
        Time((value / rate * FLICKS_PER_SECOND as f64).round() as i64)
    };
    Some((t, r))
}

fn read_range(j: &J) -> Option<(Time, Time, Rate)> {
    if j.is_null() {
        return None;
    }
    let (s, r) = read_rt(j.get("start_time")?)?;
    let (d, _) = read_rt(j.get("duration")?)?;
    Some((s, d, r))
}

fn str_of<'a>(j: &'a J, k: &str) -> &'a str {
    j.get(k).and_then(|v| v.as_str()).unwrap_or("")
}

fn razor_meta(j: &J) -> &J {
    static NULL: J = J::Null;
    j.get("metadata").and_then(|m| m.get("razor")).unwrap_or(&NULL)
}

fn read_marker(j: &J, offset: Time) -> Option<XMarker> {
    let (s, d, _) = read_range(j.get("marked_range")?)?;
    let rm = razor_meta(j);
    let color = match rm.get("color").and_then(|v| v.as_str()) {
        Some(c) => label_from(c),
        None => label_from(str_of(j, "color")),
    };
    Some(XMarker {
        time: s - offset,
        duration: d,
        name: str_of(j, "name").to_string(),
        note: str_of(j, "comment").to_string(),
        color,
        kind: marker_kind_from(rm.get("kind").and_then(|v| v.as_str()).unwrap_or("standard")),
    })
}

struct Reader<'a> {
    opts: &'a ImportOptions<'a>,
    warnings: Vec<String>,
    /// Razor compound index in the document -> compound in the timeline being read.
    compounds: std::collections::HashMap<u64, usize>,
}

impl Reader<'_> {
    fn warn(&mut self, s: impl Into<String>) {
        let s = s.into();
        if !self.warnings.contains(&s) {
            self.warnings.push(s);
        }
    }

    fn media(&mut self, tl: &mut Timeline, r: &J, video: bool) -> Option<usize> {
        let (name, _) = schema(r);
        let label = str_of(r, "name").to_string();
        let path = match name {
            "ExternalReference" => {
                let url = str_of(r, "target_url");
                match url_to_path(url) {
                    Some(p) => {
                        let pp = std::path::Path::new(&p);
                        if pp.is_relative() {
                            if let Some(b) = &self.opts.base_dir {
                                b.join(pp).to_string_lossy().into_owned()
                            } else {
                                p
                            }
                        } else {
                            p
                        }
                    }
                    None => {
                        self.warn(format!("media at {url} isn't a local file"));
                        url.to_string()
                    }
                }
            }
            "MissingReference" => {
                self.warn("some clips have no media reference; added as missing media");
                if label.is_empty() { "Missing Media".to_string() } else { label.clone() }
            }
            "ImageSequenceReference" => {
                self.warn("image sequences aren't supported; added as missing media");
                str_of(r, "target_url_base").to_string()
            }
            other => {
                self.warn(format!("{other} media references aren't supported"));
                return None;
            }
        };
        let mut m = XMedia::new(path.clone(), if label.is_empty() { crate::fileurl::file_name(&path).to_string() } else { label });
        if let Some((s, d, rate)) = r.get("available_range").and_then(read_range) {
            m.start_tc = s;
            m.duration = Some(d);
            m.rate = Some(rate);
        }
        let rm = razor_meta(r);
        if !rm.is_null() {
            m.has_video = rm.get("has_video").and_then(|v| v.as_bool()).unwrap_or(video);
            m.audio_channels = rm.get("audio_channels").and_then(|v| v.as_u64()).unwrap_or(2) as u16;
            m.audio_rate = rm.get("audio_rate").and_then(|v| v.as_u64()).unwrap_or(48000) as u32;
            m.audio_streams = rm.get("audio_streams").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            m.size = rm.get("size").and_then(|v| serde_json::from_value::<Option<(u32, u32)>>(v.clone()).ok()).flatten();
            m.kind = match rm.get("kind").and_then(|v| v.as_str()) {
                Some("audio") => MediaKind::Audio,
                Some("image") => MediaKind::Image,
                _ => MediaKind::Video,
            };
            if m.kind == MediaKind::Image {
                m.duration = Some(Time::MAX);
            }
        } else {
            m.has_video = video;
            if !video {
                m.kind = MediaKind::Audio;
            }
        }
        let i = tl.media_index(m);
        if video && !tl.media[i].has_video {
            tl.media[i].has_video = true;
            tl.media[i].kind = MediaKind::Video;
        }
        Some(i)
    }

    fn clip(&mut self, tl: &mut Timeline, j: &J, start: Time, dur: Time, video: bool) -> Option<XClip> {
        let rm = razor_meta(j);
        let refs = if schema(j).1 >= 2 {
            let key = str_of(j, "active_media_reference_key");
            let key = if key.is_empty() { "DEFAULT_MEDIA" } else { key };
            j.get("media_references").and_then(|m| m.get(key).or_else(|| m.as_object().and_then(|o| o.values().next())))
        } else {
            j.get("media_reference")
        };
        let src_start = j.get("source_range").and_then(read_range).map(|r| r.0);
        let mut look = XLook::default();
        if let Some(l) = rm.get("look") {
            look = look_from(l);
        }
        let label = rm.get("label").and_then(|v| v.as_str()).map(label_from).unwrap_or(Label::None);
        let link = rm.get("link").and_then(|v| v.as_u64()).map(|v| v as u32);
        let effects: Vec<EffectInstance> = rm.get("effects").and_then(|e| serde_json::from_value(e.clone()).ok()).unwrap_or_default();
        let content;
        let mut marker_offset = Time::ZERO;
        match refs {
            Some(r) if schema(r).0 == "GeneratorReference" => {
                let kind = str_of(r, "generator_kind");
                if let Some(t) = rm.get("title").and_then(|t| serde_json::from_value::<Title>(t.clone()).ok()) {
                    content = XContent::Title(t);
                } else if let Some(g) = rm.get("generator").and_then(|t| serde_json::from_value::<EffectInstance>(t.clone()).ok()) {
                    content = XContent::Generator(g);
                } else if let Some(sh) = rm.get("shape").and_then(|t| serde_json::from_value::<Shape>(t.clone()).ok()) {
                    content = XContent::Shape(sh);
                } else if rm.get("adjustment").is_some() {
                    content = XContent::Adjustment;
                } else if kind.eq_ignore_ascii_case("SolidColor") {
                    let c = r.get("parameters").and_then(|p| p.get("color")).and_then(|c| c.as_str()).and_then(Rgba::hex).unwrap_or(Rgba::BLACK);
                    content = XContent::Solid(c);
                } else if kind.eq_ignore_ascii_case("Title") || kind.to_ascii_lowercase().contains("text") {
                    let text = r.get("parameters").and_then(|p| p.get("text")).and_then(|c| c.as_str()).unwrap_or("").to_string();
                    content = XContent::Title(Title {
                        text,
                        style: TextStyle::default(),
                        position: [0.5, 0.5],
                        max_width: 1.0,
                        anim_in: TextAnim::None,
                        anim_out: TextAnim::None,
                        anim_duration: Time::from_millis(400),
                    });
                } else {
                    self.warn(format!("{kind} generators aren't supported; left out"));
                    return None;
                }
            }
            Some(r) => {
                let media = self.media(tl, r, video)?;
                let first = src_start.unwrap_or(tl.media[media].start_tc);
                marker_offset = first;
                let mut speed = match rm.get("speed").and_then(|s| serde_json::from_value::<Speed>(s.clone()).ok()) {
                    Some(s) => s,
                    None => {
                        let mut s = Speed::default();
                        for e in j.get("effects").and_then(|e| e.as_array()).into_iter().flatten() {
                            match schema(e).0 {
                                "LinearTimeWarp" => {
                                    let k = e.get("time_scalar").and_then(|v| v.as_f64()).unwrap_or(1.0);
                                    s.rate *= k.abs();
                                    if k < 0.0 {
                                        s.reverse = !s.reverse;
                                    }
                                }
                                "FreezeFrame" => s.rate = 0.0,
                                other => self.warn(format!("{other} effects aren't imported")),
                            }
                        }
                        s
                    }
                };
                let rel = first - tl.media[media].start_tc;
                let source_in = if !speed.remap.is_empty() {
                    // Remap keys are offsets from source_in; first frame is source_in + key0.
                    rel - speed.remap.first().map(|k| k.source).unwrap_or(Time::ZERO)
                } else if speed.reverse {
                    rel - dur.scale(speed.rate.abs())
                } else {
                    rel
                };
                if speed.rate < 0.0 {
                    speed.rate = speed.rate.abs();
                }
                let stream = if video { XStream::Video } else { XStream::Audio(rm.get("audio_stream").and_then(|v| v.as_u64()).unwrap_or(0) as u32) };
                content = match rm.get("multicam") {
                    // The clip is the active angle; Razor's multicam rides in metadata.
                    Some(m) if m.get("index").and_then(|v| v.as_u64()).map(|i| (i as usize) < tl.multicams.len()).unwrap_or(false) => XContent::Multicam {
                        mc: m["index"].as_u64().unwrap() as usize,
                        source_in: Time(m.get("source_in").and_then(|v| v.as_i64()).unwrap_or(0)),
                        angle: m.get("angle").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                        audio_angle: m.get("audio_angle").and_then(|v| v.as_u64()).map(|v| v as u32),
                    },
                    _ => XContent::Media { media, source_in, speed, stream },
                };
            }
            None => {
                self.warn("clips without media references left out");
                return None;
            }
        }
        if let (Some(s), XContent::Title(_) | XContent::Solid(_)) = (src_start, &content) {
            marker_offset = s;
        }
        let markers = j.get("markers").and_then(|m| m.as_array()).into_iter().flatten().filter_map(|m| read_marker(m, marker_offset)).collect();
        Some(XClip {
            name: str_of(j, "name").to_string(),
            start,
            duration: dur,
            content,
            enabled: j.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
            link,
            markers,
            look,
            label,
            effects,
        })
    }

    /// A nested Stack: a compound with its tracks (Razor's compound index joins the video and
    /// audio halves of one nested sequence).
    fn stack(&mut self, tl: &mut Timeline, j: &J, start: Time, dur: Time, _video: bool) -> Option<XClip> {
        let rm = razor_meta(j);
        let cm = rm.get("compound");
        let key = cm.and_then(|c| c.get("index")).and_then(|v| v.as_u64());
        let src = j.get("source_range").and_then(read_range).map(|r| r.0).unwrap_or(Time::ZERO);
        let mut tracks = Vec::new();
        for t in j.get("children").and_then(|c| c.as_array()).into_iter().flatten() {
            if schema(t).0 != "Track" {
                self.warn("only tracks are read from nested stacks");
                continue;
            }
            let tv = !str_of(t, "kind").eq_ignore_ascii_case("audio");
            tracks.push((tv, self.track(tl, t, tv)));
        }
        let idx = match key.and_then(|k| self.compounds.get(&k).copied()) {
            Some(i) => i,
            None => {
                let rate = cm.and_then(|c| c.get("rate")).and_then(|r| serde_json::from_value::<(u32, u32)>(r.clone()).ok()).map(|(n, d)| Rate::new(n, d)).unwrap_or(tl.rate);
                let g = |k: &str| cm.and_then(|c| c.get(k)).and_then(|v| v.as_u64());
                let name = cm.and_then(|c| c.get("name")).and_then(|v| v.as_str()).map(str::to_string).unwrap_or_else(|| str_of(j, "name").to_string());
                let mut c = Timeline::new(name, g("width").unwrap_or(tl.width as u64) as u32, g("height").unwrap_or(tl.height as u64) as u32, rate);
                c.sample_rate = g("sample_rate").unwrap_or(tl.sample_rate as u64) as u32;
                c.channels = g("channels").unwrap_or(tl.channels as u64) as u16;
                c.markers = cm.and_then(|c| c.get("markers")).and_then(|m| m.as_array()).into_iter().flatten().filter_map(|m| read_marker(m, Time::ZERO)).collect();
                c.captions = cm.and_then(|c| c.get("captions")).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
                tl.compounds.push(c);
                let i = tl.compounds.len() - 1;
                if let Some(k) = key {
                    self.compounds.insert(k, i);
                }
                i
            }
        };
        let comp = &mut tl.compounds[idx];
        for (tv, t) in tracks {
            if tv { comp.video.push(t) } else { comp.audio.push(t) }
        }
        let mut look = XLook::default();
        if let Some(l) = rm.get("look") {
            look = look_from(l);
        }
        Some(XClip {
            name: str_of(j, "name").to_string(),
            start,
            duration: dur,
            content: XContent::Nested { seq: idx, source_in: src },
            enabled: j.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
            link: rm.get("link").and_then(|v| v.as_u64()).map(|v| v as u32),
            markers: j.get("markers").and_then(|m| m.as_array()).into_iter().flatten().filter_map(|m| read_marker(m, src)).collect(),
            look,
            label: rm.get("label").and_then(|v| v.as_str()).map(label_from).unwrap_or(Label::None),
            effects: rm.get("effects").and_then(|e| serde_json::from_value(e.clone()).ok()).unwrap_or_default(),
        })
    }

    fn track(&mut self, tl: &mut Timeline, j: &J, video: bool) -> XTrack {
        let mut t = XTrack::new(str_of(j, "name"));
        t.enabled = j.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
        t.locked = razor_meta(j).get("locked").and_then(|v| v.as_bool()).unwrap_or(false);
        let mut cursor = Time::ZERO;
        for c in j.get("children").and_then(|c| c.as_array()).into_iter().flatten() {
            let (name, _) = schema(c);
            match name {
                "Transition" => {
                    let before = c.get("in_offset").and_then(read_rt).map(|x| x.0).unwrap_or(Time::ZERO);
                    let after = c.get("out_offset").and_then(read_rt).map(|x| x.0).unwrap_or(Time::ZERO);
                    let kind = razor_meta(c).get("kind").and_then(|v| v.as_str()).map(str::to_string).unwrap_or_else(|| {
                        if video { "razor.transition.cross_dissolve".into() } else { "razor.transition.audio_crossfade".into() }
                    });
                    t.transitions.push(XTransition { at: cursor, before, after, kind });
                }
                "Gap" | "Clip" | "Stack" | "Track" => {
                    let dur = c.get("source_range").and_then(read_range).map(|r| r.1).or_else(|| {
                        // Clips may leave source_range out and use the media's whole range.
                        let refs = c.get("media_references").and_then(|m| m.as_object()).and_then(|o| o.values().next()).or_else(|| c.get("media_reference"));
                        refs.and_then(|r| r.get("available_range")).and_then(read_range).map(|r| r.1)
                    });
                    let Some(dur) = dur else {
                        self.warn(format!("a {name} with no duration was skipped"));
                        continue;
                    };
                    if name == "Clip" {
                        if let Some(x) = self.clip(tl, c, cursor, dur, video) {
                            t.clips.push(x);
                        }
                    } else if name == "Stack" {
                        if let Some(x) = self.stack(tl, c, cursor, dur, video) {
                            t.clips.push(x);
                        }
                    } else if name != "Gap" {
                        self.warn("tracks directly inside tracks are left out (gaps in their place)");
                    }
                    cursor += dur;
                }
                other => self.warn(format!("{other} items aren't supported")),
            }
        }
        t
    }

    fn timeline(&mut self, j: &J, project: &Project) -> Result<Timeline> {
        let rm = razor_meta(j);
        let stack = j.get("tracks").ok_or_else(|| anyhow!("timeline has no tracks"))?;
        let tracks: Vec<&J> = stack.get("children").and_then(|c| c.as_array()).map(|a| a.iter().collect()).unwrap_or_default();
        // Rate: Razor's own, the global start time, or the first duration we find.
        let mut rate = rm.get("rate").and_then(|r| serde_json::from_value::<(u32, u32)>(r.clone()).ok()).map(|(n, d)| Rate::new(n, d));
        if rate.is_none() {
            rate = j.get("global_start_time").and_then(read_rt).map(|x| x.1);
        }
        if rate.is_none() {
            rate = tracks
                .iter()
                .flat_map(|t| t.get("children").and_then(|c| c.as_array()).into_iter().flatten())
                .find_map(|c| c.get("source_range").and_then(|r| r.get("duration")).and_then(read_rt).map(|x| x.1));
        }
        let rate = self.opts.rate.or(rate).unwrap_or(project.settings.default_sequence.rate);
        let ds = &project.settings.default_sequence;
        let (w, h) = match (rm.get("width").and_then(|v| v.as_u64()), rm.get("height").and_then(|v| v.as_u64())) {
            (Some(w), Some(h)) => (w as u32, h as u32),
            _ => self.opts.size.unwrap_or((ds.width, ds.height)),
        };
        let mut tl = Timeline::new(str_of(j, "name"), w, h, rate);
        tl.sample_rate = rm.get("sample_rate").and_then(|v| v.as_u64()).unwrap_or(48000) as u32;
        tl.channels = rm.get("channels").and_then(|v| v.as_u64()).unwrap_or(2) as u16;
        tl.captions = rm.get("captions").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        self.compounds.clear();
        // Multicams first: clips point at them by index.
        for m in rm.get("multicams").and_then(|m| m.as_array()).into_iter().flatten() {
            let mut angles = Vec::new();
            for a in m.get("angles").and_then(|a| a.as_array()).into_iter().flatten() {
                let Some(r) = a.get("media") else { continue };
                let hv = razor_meta(r).get("has_video").and_then(|v| v.as_bool()).unwrap_or(true);
                let Some(media) = self.media(&mut tl, r, hv) else { continue };
                angles.push(XAngle { name: str_of(a, "name").to_string(), media, offset: Time(a.get("offset").and_then(|v| v.as_i64()).unwrap_or(0)) });
            }
            tl.multicams.push(XMulticam { name: str_of(m, "name").to_string(), angles, duration: Time(m.get("duration").and_then(|v| v.as_i64()).unwrap_or(0)) });
        }
        for t in tracks {
            if schema(t).0 != "Track" {
                self.warn("only tracks are read from the top-level stack");
                continue;
            }
            let video = !str_of(t, "kind").eq_ignore_ascii_case("audio");
            let x = self.track(&mut tl, t, video);
            if video { tl.video.push(x) } else { tl.audio.push(x) }
        }
        for m in stack.get("markers").and_then(|m| m.as_array()).into_iter().flatten() {
            if let Some(x) = read_marker(m, Time::ZERO) {
                tl.markers.push(x);
            }
        }
        // Track-level markers have nowhere else to go.
        for t in stack.get("children").and_then(|c| c.as_array()).into_iter().flatten() {
            for m in t.get("markers").and_then(|m| m.as_array()).into_iter().flatten() {
                if let Some(x) = read_marker(m, Time::ZERO) {
                    tl.markers.push(x);
                }
            }
        }
        if tl.media.iter().any(|m| m.has_video) {
            for m in &mut tl.media {
                if m.kind == MediaKind::Audio {
                    m.has_video = false;
                }
            }
        }
        tl.sort();
        tl.auto_link();
        Ok(tl)
    }
}

/// Read every timeline in an OTIO document (a Timeline, or a SerializableCollection of them).
pub fn read(text: &str, project: &Project, opts: &ImportOptions) -> Result<(Vec<Timeline>, Vec<String>)> {
    let j: J = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text)).map_err(|e| anyhow!("not OTIO JSON: {e}"))?;
    let mut r = Reader { opts, warnings: Vec::new(), compounds: Default::default() };
    let mut out = Vec::new();
    let mut stack = vec![&j];
    while let Some(n) = stack.pop() {
        match schema(n).0 {
            "Timeline" => out.push(r.timeline(n, project)?),
            "SerializableCollection" => {
                for c in n.get("children").and_then(|c| c.as_array()).into_iter().flatten().rev() {
                    stack.push(c);
                }
            }
            _ => {}
        }
    }
    if out.is_empty() {
        bail!("no OTIO timeline in the document");
    }
    Ok((out, r.warnings))
}

pub fn import(text: &str, project: &mut Project, opts: &ImportOptions) -> Result<ImportReport> {
    let (tls, w) = read(text, project, opts)?;
    let mut rep = ImportReport { warnings: w, ..Default::default() };
    for tl in tls {
        rep.merge(tl.build(project, opts));
    }
    Ok(rep)
}
