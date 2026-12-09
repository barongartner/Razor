//! OpenTimelineIO JSON (`.otio`): Timeline, Stack, Track, Clip, Gap, Transition, Marker,
//! ExternalReference, GeneratorReference, LinearTimeWarp and FreezeFrame, RationalTime at the
//! sequence rate.
//!
//! Conventions (the same ones OTIO's CMX adapter uses): a clip's `source_range` starts at the
//! media time of its first frame (media timecode included) and lasts as long as the clip is on
//! the timeline; a time warp effect says how fast it plays. Transitions sit between items and
//! take no time; `in_offset` reaches back into the outgoing item, `out_offset` forward into the
//! incoming one. Things OTIO has no field for (Razor speed ramps, marker kinds, labels,
//! transform and opacity, titles) ride along in `metadata.razor`, so a Razor round trip is
//! exact and other apps just ignore them.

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
    J::Object(m)
}

fn look_from(j: &J) -> XLook {
    let f = |k: &str| j.get(k).and_then(|v| v.as_f64());
    let v2 = |k: &str| j.get(k).and_then(|v| serde_json::from_value::<[f64; 2]>(v.clone()).ok());
    XLook {
        opacity: f("opacity"),
        position: v2("position"),
        scale: v2("scale"),
        rotation: f("rotation"),
        crop: j.get("crop").and_then(|v| serde_json::from_value::<[f64; 4]>(v.clone()).ok()),
        fit: j.get("fit").and_then(|v| v.as_str()).map(str::to_string),
        volume_db: f("volume_db"),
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

fn clip_json(tl: &Timeline, c: &XClip, warnings: &mut Vec<String>) -> J {
    let r = tl.rate;
    let mut razor = Map::new();
    razor.insert("look".into(), look_json(&c.look));
    razor.insert("label".into(), json!(label_name(c.label)));
    if let Some(l) = c.link {
        razor.insert("link".into(), json!(l));
    }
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
                warnings.push("speed ramps are written as their average speed (exact ramp kept in metadata for Razor)".into());
            }
            razor.insert("speed".into(), serde_json::to_value(speed).unwrap());
            if let XStream::Audio(n) = stream {
                razor.insert("audio_stream".into(), json!(n));
            }
            (trange(first, c.duration, mr, r), media_ref(m, r), effects)
        }
        XContent::Title(t) => {
            razor.insert("title".into(), serde_json::to_value(t).unwrap());
            let g = json!({
                "OTIO_SCHEMA": "GeneratorReference.1",
                "name": "Title",
                "generator_kind": "Title",
                "parameters": {"text": t.text},
                "available_range": J::Null,
                "available_image_bounds": J::Null,
                "metadata": {},
            });
            (trange(Time::ZERO, c.duration, r, r), g, Vec::new())
        }
        XContent::Solid(col) => {
            let g = json!({
                "OTIO_SCHEMA": "GeneratorReference.1",
                "name": "Solid Color",
                "generator_kind": "SolidColor",
                "parameters": {"color": col.to_hex()},
                "available_range": J::Null,
                "available_image_bounds": J::Null,
                "metadata": {},
            });
            (trange(Time::ZERO, c.duration, r, r), g, Vec::new())
        }
        XContent::Other(_) => unreachable!("written as a gap"),
    };
    json!({
        "OTIO_SCHEMA": "Clip.2",
        "name": c.name,
        "source_range": source_range,
        "effects": effects,
        "markers": c.markers.iter().map(|m| marker_json(m, c.source_at(Time::ZERO).map(|s| s + c.media().map(|i| tl.media[i].start_tc).unwrap_or(Time::ZERO)).unwrap_or(Time::ZERO), r)).collect::<Vec<_>>(),
        "enabled": c.enabled,
        "media_references": {"DEFAULT_MEDIA": mref},
        "active_media_reference_key": "DEFAULT_MEDIA",
        "metadata": {"razor": J::Object(razor)},
    })
}

fn track_json(tl: &Timeline, t: &XTrack, kind: &str, warnings: &mut Vec<String>) -> J {
    let r = tl.rate;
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
        if let XContent::Other(k) = &c.content {
            warnings.push(format!("{k} clips can't go in OTIO; written as gaps"));
            children.push(gap(c.duration, r));
        } else {
            children.push(clip_json(tl, c, warnings));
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

/// Write a timeline as OTIO JSON.
pub fn write(tl: &Timeline) -> Exported {
    let mut warnings = Vec::new();
    let r = tl.rate;
    let mut tracks = Vec::new();
    for t in &tl.video {
        tracks.push(track_json(tl, t, "Video", &mut warnings));
    }
    for t in &tl.audio {
        tracks.push(track_json(tl, t, "Audio", &mut warnings));
    }
    warnings.dedup();
    let doc = json!({
        "OTIO_SCHEMA": "Timeline.1",
        "name": tl.name,
        "global_start_time": rt(Time::ZERO, r),
        "metadata": {"razor": {
            "width": tl.width, "height": tl.height,
            "rate": [tl.rate.num, tl.rate.den],
            "sample_rate": tl.sample_rate, "channels": tl.channels,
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
    Exported { text: serde_json::to_string_pretty(&doc).unwrap(), warnings }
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
        let content;
        let mut marker_offset = Time::ZERO;
        match refs {
            Some(r) if schema(r).0 == "GeneratorReference" => {
                let kind = str_of(r, "generator_kind");
                if let Some(t) = rm.get("title").and_then(|t| serde_json::from_value::<Title>(t.clone()).ok()) {
                    content = XContent::Title(t);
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
                content = XContent::Media { media, source_in, speed, stream };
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
                    } else if name != "Gap" {
                        self.warn("nested stacks and tracks inside tracks are left out (gaps in their place)");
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
    let mut r = Reader { opts, warnings: Vec::new() };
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
