//! Final Cut Pro 7 XML (xmeml version 4 or 5), the format Premiere Pro and Resolve import as
//! "XML".
//!
//! Layout follows FCP7: a sequence with `media/video/track` and `media/audio/track`,
//! `clipitem`s with `start`/`end` (record frames) and `in`/`out` (source frames), a full
//! `file` the first time a file appears and `<file id=".."/>` after that, `link`s tying video
//! to its audio, `transitionitem`s with alignment (`start` or `end` of a clip next to a
//! transition is -1, and its in/out run cut to cut), Time Remap for speed, Opacity, Basic
//! Motion and Audio Levels filters, color mattes and text as generator items, and markers.

use crate::fileurl::{file_name, path_to_localhost_url, url_to_path};
use crate::model::*;
use crate::timecode::{can_drop, frames_to_tc, tc_to_frames};
use crate::xml::{parse, Element, XmlWriter};
use anyhow::{anyhow, bail, Result};
use razor_core::*;
use std::collections::HashMap;

/// Premiere's time unit: 254,016,000,000 per second, which is exactly 360 per flick.
pub const TICKS_PER_FLICK: i64 = 360;

#[derive(Clone, Debug)]
pub struct XmemlOptions {
    /// 4 or 5. Premiere writes 4, FCP7 wrote 5; both read either.
    pub version: u32,
}

impl Default for XmemlOptions {
    fn default() -> Self {
        XmemlOptions { version: 4 }
    }
}

fn rate_parts(r: Rate) -> (u32, bool) {
    let ntsc = r.den == 1001;
    (r.nominal_fps(), ntsc)
}

fn write_rate(w: &mut XmlWriter, r: Rate) {
    let (tb, ntsc) = rate_parts(r);
    w.open("rate", &[]);
    w.leaf("timebase", &[], &tb.to_string());
    w.leaf("ntsc", &[], if ntsc { "TRUE" } else { "FALSE" });
    w.close();
}

fn read_rate(e: &Element) -> Option<Rate> {
    let r = e.child("rate")?;
    let tb: u32 = r.child_text("timebase")?.parse().ok()?;
    let ntsc = r.child_text("ntsc").map(|s| s.eq_ignore_ascii_case("true")).unwrap_or(false);
    Some(if ntsc { Rate::new(tb * 1000, 1001) } else { Rate::new(tb, 1) })
}

fn b(v: bool) -> &'static str {
    if v { "TRUE" } else { "FALSE" }
}

struct W<'a> {
    tl: &'a Timeline,
    w: XmlWriter,
    rate: Rate,
    files_written: Vec<bool>,
    warnings: Vec<String>,
    /// (track kind video?, track index, clip index) -> clipitem id
    ids: HashMap<(bool, usize, usize), String>,
    next_gen: u32,
}

impl W<'_> {
    fn f(&self, t: Time) -> i64 {
        t.frame_round(self.rate)
    }

    fn warn(&mut self, s: impl Into<String>) {
        let s = s.into();
        if !self.warnings.contains(&s) {
            self.warnings.push(s);
        }
    }

    fn timecode(&mut self, frames: i64) {
        let r = self.rate;
        let drop = can_drop(r);
        self.w.open("timecode", &[]);
        write_rate(&mut self.w, r);
        self.w.leaf("string", &[], &frames_to_tc(frames, r, drop));
        self.w.leaf("frame", &[], &frames.to_string());
        self.w.leaf("displayformat", &[], if drop { "DF" } else { "NDF" });
        self.w.close();
    }

    fn file(&mut self, mi: usize) {
        let id = format!("file-{}", mi + 1);
        if self.files_written[mi] {
            self.w.empty("file", &[("id", &id)]);
            return;
        }
        self.files_written[mi] = true;
        let m = &self.tl.media[mi];
        let r = self.rate;
        self.w.open("file", &[("id", &id)]);
        self.w.leaf("name", &[], file_name(&m.path));
        self.w.leaf("pathurl", &[], &path_to_localhost_url(&m.path));
        write_rate(&mut self.w, r);
        if let Some(d) = m.duration.filter(|d| *d < Time::MAX) {
            self.w.leaf("duration", &[], &d.frame_round(r).to_string());
        }
        let tc = m.start_tc.frame_round(r);
        self.timecode(tc);
        self.w.open("media", &[]);
        if m.has_video {
            let (wd, ht) = m.size.unwrap_or((self.tl.width, self.tl.height));
            self.w.open("video", &[]);
            self.w.open("samplecharacteristics", &[]);
            write_rate(&mut self.w, m.rate.unwrap_or(r));
            self.w.leaf("width", &[], &wd.to_string());
            self.w.leaf("height", &[], &ht.to_string());
            self.w.leaf("anamorphic", &[], "FALSE");
            self.w.leaf("pixelaspectratio", &[], "square");
            self.w.leaf("fielddominance", &[], "none");
            self.w.close();
            self.w.close();
        }
        if m.has_audio() {
            for _ in 0..m.audio_streams.max(1) {
                self.w.open("audio", &[]);
                self.w.open("samplecharacteristics", &[]);
                self.w.leaf("depth", &[], "16");
                self.w.leaf("samplerate", &[], &m.audio_rate.to_string());
                self.w.close();
                self.w.leaf("channelcount", &[], &m.audio_channels.to_string());
                self.w.close();
            }
        }
        self.w.close();
        self.w.close();
    }

    fn param(&mut self, id: &str, name: &str, min: Option<&str>, max: Option<&str>, value: &str) {
        self.w.open("parameter", &[("authoringApp", "PremierePro")]);
        self.w.leaf("parameterid", &[], id);
        self.w.leaf("name", &[], name);
        if let Some(v) = min {
            self.w.leaf("valuemin", &[], v);
        }
        if let Some(v) = max {
            self.w.leaf("valuemax", &[], v);
        }
        self.w.leaf("value", &[], value);
        self.w.close();
    }

    fn effect_head(&mut self, name: &str, id: &str, cat: &str, ty: &str, media: &str) {
        self.w.open("effect", &[]);
        self.w.leaf("name", &[], name);
        self.w.leaf("effectid", &[], id);
        self.w.leaf("effectcategory", &[], cat);
        self.w.leaf("effecttype", &[], ty);
        self.w.leaf("mediatype", &[], media);
    }

    fn filters(&mut self, c: &XClip, video: bool) {
        if let Some(sp) = c.speed() {
            if !sp.is_normal() {
                if !sp.remap.is_empty() {
                    self.warn("speed ramps are written as their average speed");
                }
                let r = c.signed_rate();
                self.w.open("filter", &[]);
                self.effect_head("Time Remap", "timeremap", "motion", "motion", if video { "video" } else { "audio" });
                self.param("variablespeed", "variablespeed", Some("0"), Some("1"), "0");
                self.param("speed", "speed", Some("-100000"), Some("100000"), &fmt_num(r.abs() * 100.0));
                self.param("reverse", "reverse", None, None, b(r < 0.0));
                self.param("frameblending", "frameblending", None, None, b(sp.frame_blend != FrameBlend::Nearest));
                self.w.close();
                self.w.close();
            }
        }
        let l = &c.look;
        if video && (l.position.is_some() || l.scale.is_some() || l.rotation.is_some()) {
            self.w.open("filter", &[]);
            self.effect_head("Basic Motion", "basic", "motion", "motion", "video");
            let s = l.scale.unwrap_or([100.0, 100.0]);
            if (s[0] - s[1]).abs() > 1e-9 {
                self.warn("non-uniform scale written as its width scale");
            }
            self.param("scale", "Scale", Some("0"), Some("1000"), &fmt_num(s[0]));
            self.param("rotation", "Rotation", Some("-8640"), Some("8640"), &fmt_num(l.rotation.unwrap_or(0.0)));
            let p = l.position.unwrap_or([0.5, 0.5]);
            self.w.open("parameter", &[("authoringApp", "PremierePro")]);
            self.w.leaf("parameterid", &[], "center");
            self.w.leaf("name", &[], "Center");
            self.w.open("value", &[]);
            self.w.leaf("horiz", &[], &fmt_num(p[0] - 0.5));
            self.w.leaf("vert", &[], &fmt_num(p[1] - 0.5));
            self.w.close();
            self.w.close();
            self.w.close();
            self.w.close();
        }
        if video {
            if let Some(o) = l.opacity {
                self.w.open("filter", &[]);
                self.effect_head("Opacity", "opacity", "motion", "motion", "video");
                self.param("opacity", "opacity", Some("0"), Some("100"), &fmt_num(o));
                self.w.close();
                self.w.close();
            }
            if l.crop.is_some() {
                self.warn("crop isn't written to Premiere XML");
            }
        } else if let Some(db) = l.volume_db {
            self.w.open("filter", &[]);
            self.effect_head("Audio Levels", "audiolevels", "audiolevels", "audiolevels", "audio");
            self.param("level", "Level", Some("0"), Some("3.98109"), &fmt_num(10f64.powf(db / 20.0)));
            self.w.close();
            self.w.close();
        }
    }

    fn markers(&mut self, ms: &[XMarker], zero: i64) {
        for m in ms {
            self.w.open("marker", &[]);
            self.w.leaf("comment", &[], &m.note);
            self.w.leaf("name", &[], &m.name);
            let i = zero + self.f(m.time);
            self.w.leaf("in", &[], &i.to_string());
            let out = if m.duration > Time::ZERO { (i + self.f(m.duration)).to_string() } else { "-1".into() };
            self.w.leaf("out", &[], &out);
            self.w.close();
        }
    }

    fn transition(&mut self, t: &XTrack, x: &XTransition, video: bool) {
        let (out, inc) = t.sides(x.at);
        let align = match (out.is_some(), inc.is_some()) {
            (false, true) => "start-black",
            (true, false) => "end-black",
            _ if x.before == Time::ZERO => "start",
            _ if x.after == Time::ZERO => "end",
            _ => "center",
        };
        let r = x.range();
        self.w.open("transitionitem", &[]);
        write_rate(&mut self.w, self.rate);
        self.w.leaf("start", &[], &self.f(r.start).to_string());
        self.w.leaf("end", &[], &self.f(r.end).to_string());
        self.w.leaf("alignment", &[], align);
        self.w.leaf("cutPointTicks", &[], &(x.before.0 * TICKS_PER_FLICK).to_string());
        if video {
            self.effect_head("Cross Dissolve", "Cross Dissolve", "Dissolve", "transition", "video");
            self.w.leaf("wipecode", &[], "0");
            self.w.leaf("wipeaccuracy", &[], "100");
            self.w.leaf("startratio", &[], "0");
            self.w.leaf("endratio", &[], "1");
            self.w.leaf("reverse", &[], "FALSE");
        } else {
            self.effect_head("Cross Fade (+3dB)", "KGAudioTransCrossFade3dB", "Audio Transitions", "transition", "audio");
        }
        self.w.close();
        self.w.close();
    }

    fn track(&mut self, video: bool, ti: usize) {
        let tl = self.tl;
        let t = if video { &tl.video[ti] } else { &tl.audio[ti] };
        self.w.open("track", &[]);
        let mut xi = 0;
        for (ci, c) in t.clips.iter().enumerate() {
            while xi < t.transitions.len() && t.transitions[xi].at <= c.start {
                self.transition(t, &t.transitions[xi], video);
                xi += 1;
            }
            let id = self.ids[&(video, ti, ci)].clone();
            let head_tr = t.transitions.iter().find(|x| x.at == c.start);
            let tail_tr = t.transitions.iter().find(|x| x.at == c.end());
            let (start, end) = (if head_tr.is_some() { -1 } else { self.f(c.start) }, if tail_tr.is_some() { -1 } else { self.f(c.end()) });
            match &c.content {
                XContent::Media { media, stream, .. } => {
                    let m = &tl.media[*media];
                    let first = self.f(c.source_at(Time::ZERO).unwrap() + m.start_tc) - self.f(m.start_tc);
                    // Next to a transition, in/out reach into it (FCP7 and Premiere read the
                    // clip's media as running through the transition).
                    let rec_a = head_tr.map(|x| x.at - x.before).unwrap_or(c.start);
                    let rec_b = tail_tr.map(|x| x.at + x.after).unwrap_or(c.end());
                    let sa = self.f(c.source_at(rec_a - c.start).unwrap());
                    let sb = self.f(c.source_at(rec_b - c.start).unwrap());
                    let (src_in, src_out) = if sa == sb { (sa, sa + 1) } else { (sa.min(sb), sa.max(sb)) };
                    self.w.open("clipitem", &[("id", &id)]);
                    self.w.leaf("masterclipid", &[], &format!("masterclip-{}", media + 1));
                    self.w.leaf("name", &[], &c.name);
                    self.w.leaf("enabled", &[], b(c.enabled));
                    if let Some(d) = m.duration.filter(|d| *d < Time::MAX) {
                        self.w.leaf("duration", &[], &self.f(d).to_string());
                    }
                    write_rate(&mut self.w, self.rate);
                    self.w.leaf("start", &[], &start.to_string());
                    self.w.leaf("end", &[], &end.to_string());
                    self.w.leaf("in", &[], &src_in.to_string());
                    self.w.leaf("out", &[], &src_out.to_string());
                    if video {
                        self.w.leaf("alphatype", &[], "none");
                    }
                    self.file(*media);
                    if let XStream::Audio(k) = stream {
                        self.w.open("sourcetrack", &[]);
                        self.w.leaf("mediatype", &[], "audio");
                        self.w.leaf("trackindex", &[], &(k + 1).to_string());
                        self.w.close();
                    }
                    self.filters(c, video);
                    // Links: this clip and every clip sharing its link number.
                    if let Some(l) = c.link {
                        let mut linked: Vec<(bool, usize, usize)> = Vec::new();
                        for (vv, list) in [(true, &tl.video), (false, &tl.audio)] {
                            for (tj, tt) in list.iter().enumerate() {
                                for (cj, cc) in tt.clips.iter().enumerate() {
                                    if cc.link == Some(l) {
                                        linked.push((vv, tj, cj));
                                    }
                                }
                            }
                        }
                        if linked.len() > 1 {
                            for (gi, (vv, tj, cj)) in linked.iter().enumerate() {
                                self.w.open("link", &[]);
                                self.w.leaf("linkclipref", &[], &self.ids[&(*vv, *tj, *cj)].clone());
                                self.w.leaf("mediatype", &[], if *vv { "video" } else { "audio" });
                                self.w.leaf("trackindex", &[], &(tj + 1).to_string());
                                self.w.leaf("clipindex", &[], &(cj + 1).to_string());
                                if !*vv {
                                    self.w.leaf("groupindex", &[], &(gi.max(1)).to_string());
                                }
                                self.w.close();
                            }
                        }
                    }
                    self.markers(&c.markers.clone(), first);
                    self.w.close();
                }
                XContent::Title(t_) => {
                    self.next_gen += 1;
                    self.w.open("generatoritem", &[("id", &id)]);
                    self.w.leaf("name", &[], &c.name);
                    self.w.leaf("enabled", &[], b(c.enabled));
                    self.w.leaf("duration", &[], &self.f(c.duration).to_string());
                    write_rate(&mut self.w, self.rate);
                    self.w.leaf("start", &[], &start.to_string());
                    self.w.leaf("end", &[], &end.to_string());
                    self.w.leaf("in", &[], "0");
                    self.w.leaf("out", &[], &self.f(c.duration).to_string());
                    self.w.leaf("anamorphic", &[], "FALSE");
                    self.w.leaf("alphatype", &[], "black");
                    self.effect_head("Text", "Text", "Text", "generator", "video");
                    self.param("str", "Text", None, None, &t_.text);
                    self.param("fontname", "Font", None, None, &t_.style.font);
                    self.param("fontsize", "Size", Some("0"), Some("1000"), &fmt_num(t_.style.size * self.tl.height as f64 / 1080.0));
                    let align = match t_.style.align {
                        Align::Left => "1",
                        Align::Center => "2",
                        Align::Right => "3",
                    };
                    self.param("fontalign", "Alignment", Some("1"), Some("3"), align);
                    self.w.open("parameter", &[("authoringApp", "PremierePro")]);
                    self.w.leaf("parameterid", &[], "origin");
                    self.w.leaf("name", &[], "Origin");
                    self.w.open("value", &[]);
                    self.w.leaf("horiz", &[], &fmt_num(t_.position[0] - 0.5));
                    self.w.leaf("vert", &[], &fmt_num(t_.position[1] - 0.5));
                    self.w.close();
                    self.w.close();
                    self.w.close();
                    self.filters(c, true);
                    self.markers(&c.markers.clone(), 0);
                    self.w.close();
                }
                XContent::Solid(col) => {
                    self.w.open("generatoritem", &[("id", &id)]);
                    self.w.leaf("name", &[], &c.name);
                    self.w.leaf("enabled", &[], b(c.enabled));
                    self.w.leaf("duration", &[], &self.f(c.duration).to_string());
                    write_rate(&mut self.w, self.rate);
                    self.w.leaf("start", &[], &start.to_string());
                    self.w.leaf("end", &[], &end.to_string());
                    self.w.leaf("in", &[], "0");
                    self.w.leaf("out", &[], &self.f(c.duration).to_string());
                    self.effect_head("Color", "Color", "Matte", "generator", "video");
                    self.w.open("parameter", &[("authoringApp", "PremierePro")]);
                    self.w.leaf("parameterid", &[], "fillcolor");
                    self.w.leaf("name", &[], "Color");
                    self.w.open("value", &[]);
                    let ch = |v: f32| ((v.clamp(0.0, 1.0) * 255.0).round() as u32).to_string();
                    self.w.leaf("alpha", &[], &ch(col.a));
                    self.w.leaf("red", &[], &ch(col.r));
                    self.w.leaf("green", &[], &ch(col.g));
                    self.w.leaf("blue", &[], &ch(col.b));
                    self.w.close();
                    self.w.close();
                    self.w.close();
                    self.filters(c, true);
                    self.w.close();
                }
                XContent::Other(_) => unreachable!("filtered before writing"),
            }
        }
        while xi < t.transitions.len() {
            self.transition(t, &t.transitions[xi], video);
            xi += 1;
        }
        self.w.leaf("enabled", &[], b(t.enabled));
        self.w.leaf("locked", &[], b(t.locked));
        self.w.close();
    }
}

fn fmt_num(v: f64) -> String {
    let s = format!("{:.6}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if s == "-0" { "0".into() } else { s }
}

/// Write a timeline as xmeml.
pub fn write(tl: &Timeline, opts: &XmemlOptions) -> Exported {
    let mut t = tl.clone();
    t.sort();
    let mut warnings = Vec::new();
    for tr in t.video.iter_mut().chain(t.audio.iter_mut()) {
        let n = tr.clips.len();
        tr.clips.retain(|c| !matches!(c.content, XContent::Other(_)));
        if tr.clips.len() != n {
            warnings.push("shapes, adjustment layers and other generated clips can't go in Premiere XML; left out".to_string());
        }
    }
    let mut ids = HashMap::new();
    let mut n = 0;
    for (video, list) in [(true, &t.video), (false, &t.audio)] {
        for (ti, tr) in list.iter().enumerate() {
            for ci in 0..tr.clips.len() {
                n += 1;
                ids.insert((video, ti, ci), format!("clipitem-{n}"));
            }
        }
    }
    let mut w = W { tl: &t, w: XmlWriter::new(), rate: t.rate, files_written: vec![false; t.media.len()], warnings, ids, next_gen: 0 };
    w.w.declaration(Some("xmeml"));
    w.w.open("xmeml", &[("version", &opts.version.to_string())]);
    w.w.open("sequence", &[("id", "sequence-1")]);
    w.w.leaf("name", &[], &t.name);
    w.w.leaf("duration", &[], &t.end().frame_round(t.rate).to_string());
    write_rate(&mut w.w, t.rate);
    w.timecode(0);
    w.w.leaf("in", &[], "-1");
    w.w.leaf("out", &[], "-1");
    w.w.open("media", &[]);
    w.w.open("video", &[]);
    w.w.open("format", &[]);
    w.w.open("samplecharacteristics", &[]);
    write_rate(&mut w.w, t.rate);
    w.w.leaf("width", &[], &t.width.to_string());
    w.w.leaf("height", &[], &t.height.to_string());
    w.w.leaf("anamorphic", &[], "FALSE");
    w.w.leaf("pixelaspectratio", &[], "square");
    w.w.leaf("fielddominance", &[], "none");
    w.w.close();
    w.w.close();
    for i in 0..t.video.len() {
        w.track(true, i);
    }
    w.w.close();
    w.w.open("audio", &[]);
    w.w.leaf("numOutputChannels", &[], &t.channels.to_string());
    w.w.open("format", &[]);
    w.w.open("samplecharacteristics", &[]);
    w.w.leaf("depth", &[], "16");
    w.w.leaf("samplerate", &[], &t.sample_rate.to_string());
    w.w.close();
    w.w.close();
    for i in 0..t.audio.len() {
        w.track(false, i);
    }
    w.w.close();
    w.w.close();
    let ms = t.markers.clone();
    w.markers(&ms, 0);
    let warnings = w.warnings;
    Exported { text: w.w.finish(), warnings }
}

pub fn export(project: &Project, seq: SequenceId, opts: &XmemlOptions) -> Result<Exported> {
    let (tl, mut w) = Timeline::from_sequence(project, seq)?;
    let mut out = write(&tl, opts);
    w.append(&mut out.warnings);
    out.warnings = w;
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Reading.

fn num(e: &Element, k: &str) -> Option<i64> {
    e.child_text(k)?.parse::<f64>().ok().map(|v| v.round() as i64)
}

fn param_value<'a>(effect: &'a Element, id: &str) -> Option<&'a Element> {
    effect.children_named("parameter").find(|p| p.child_text("parameterid").as_deref() == Some(id) || p.child_text("name").map(|n| n.eq_ignore_ascii_case(id)).unwrap_or(false)).and_then(|p| p.child("value"))
}

struct RFile {
    media: usize,
}

/// Read the sequences in an xmeml document.
pub fn read(text: &str, project: &Project, opts: &ImportOptions) -> Result<(Vec<Timeline>, Vec<String>)> {
    let root = parse(text)?;
    if root.name != "xmeml" {
        bail!("not a Final Cut Pro 7 / Premiere XML document (root is <{}>)", root.name);
    }
    let mut seqs = Vec::new();
    root.descendants_named("sequence", &mut seqs);
    // Only top-level sequences (nested ones inside clipitems are compound clips).
    let mut warnings = Vec::new();
    let mut out = Vec::new();
    // Files can be defined anywhere in the document and referenced by id later.
    let mut file_defs: HashMap<String, &Element> = HashMap::new();
    let mut all_files = Vec::new();
    root.descendants_named("file", &mut all_files);
    for f in &all_files {
        if let Some(id) = f.attr("id") {
            if f.child("pathurl").is_some() || f.child("name").is_some() {
                file_defs.entry(id.to_string()).or_insert(f);
            }
        }
    }
    for s in seqs.iter().take(64) {
        if s.child("media").is_none() {
            continue;
        }
        let rate = opts.rate.or_else(|| read_rate(s)).unwrap_or(project.settings.default_sequence.rate);
        let ds = &project.settings.default_sequence;
        let fmt = s.path("media/video/format/samplecharacteristics");
        let w = fmt.and_then(|f| f.child_text("width")).and_then(|v| v.parse().ok()).unwrap_or(ds.width);
        let h = fmt.and_then(|f| f.child_text("height")).and_then(|v| v.parse().ok()).unwrap_or(ds.height);
        let mut tl = Timeline::new(s.child_text("name").unwrap_or_else(|| "XML".into()), w, h, rate);
        if let Some(sr) = s.path_text("media/audio/format/samplecharacteristics/samplerate").and_then(|v| v.parse().ok()) {
            tl.sample_rate = sr;
        }
        if let Some(ch) = s.path_text("media/audio/numOutputChannels").and_then(|v| v.parse().ok()) {
            tl.channels = ch;
        }
        let tf = |f: i64| Time::from_frames(f, rate);
        let mut files: HashMap<String, RFile> = HashMap::new();
        // clipitem id -> (video?, track, clip index)
        let mut where_is: HashMap<String, (bool, usize, usize)> = HashMap::new();
        let mut link_sets: Vec<Vec<String>> = Vec::new();
        for (video, path) in [(true, "media/video"), (false, "media/audio")] {
            let Some(group) = s.path(path) else { continue };
            for (ti, tr) in group.children_named("track").enumerate() {
                let mut xt = XTrack::new(format!("{}{}", if video { "V" } else { "A" }, ti + 1));
                xt.enabled = tr.child_text("enabled").map(|v| !v.eq_ignore_ascii_case("false")).unwrap_or(true);
                xt.locked = tr.child_text("locked").map(|v| v.eq_ignore_ascii_case("true")).unwrap_or(false);
                // Transitions in track order with their cut points, so clips whose start or end
                // is -1 (set by the transition next to them) can be placed.
                let children: Vec<&Element> = tr.elements().filter(|e| matches!(e.name.as_str(), "transitionitem" | "clipitem" | "generatoritem")).collect();
                let cut_at = |k: usize| -> Option<(i64, i64, i64)> {
                    let it = children.get(k).filter(|e| e.name == "transitionitem")?;
                    let (st, en) = (num(it, "start")?, num(it, "end")?);
                    let align = it.child_text("alignment").unwrap_or_else(|| "center".into());
                    let cut = match align.as_str() {
                        "start" | "start-black" => st,
                        "end" | "end-black" => en,
                        _ => match it.child_text("cutPointTicks").and_then(|v| v.parse::<i64>().ok()) {
                            Some(t) => st + Time(t / TICKS_PER_FLICK).frame_round(rate),
                            None => st + (en - st) / 2,
                        },
                    };
                    Some((st, en, cut))
                };
                let tr_cuts: Vec<(i64, i64, i64)> = (0..children.len()).filter_map(cut_at).collect();
                for (k, it) in children.iter().enumerate() {
                    let is_gen = it.name == "generatoritem";
                    if it.name == "transitionitem" {
                        continue;
                    }
                    let Some(mut st) = num(it, "start") else { continue };
                    let Some(mut en) = num(it, "end") else { continue };
                    let src_in = num(it, "in").unwrap_or(0);
                    let src_out = num(it, "out").unwrap_or(src_in);
                    // A -1 start or end sits on the cut of the transition next to it, and in/out
                    // then reach into that transition: `head` and `tail` are how far.
                    let (mut head, mut tail) = (0, 0);
                    if st < 0 {
                        match k.checked_sub(1).and_then(cut_at) {
                            Some((tst, _, cut)) => {
                                st = cut;
                                head = cut - tst;
                            }
                            None => st = if en >= 0 { en - (src_out - src_in) } else { 0 },
                        }
                    }
                    if en < 0 {
                        match cut_at(k + 1) {
                            Some((_, ten, cut)) => {
                                en = cut;
                                tail = ten - cut;
                            }
                            None => en = st + (src_out - src_in),
                        }
                    }
                    if en <= st {
                        continue;
                    }
                    let name = it.child_text("name").unwrap_or_default();
                    let en_flag = it.child_text("enabled").map(|v| !v.eq_ignore_ascii_case("false")).unwrap_or(true);
                    let mut look = XLook::default();
                    let mut speed = Speed::default();
                    for f in it.children_named("filter") {
                        let Some(e) = f.child("effect") else { continue };
                        let eid = e.child_text("effectid").unwrap_or_default().to_lowercase();
                        match eid.as_str() {
                            "timeremap" => {
                                let sp = param_value(e, "speed").and_then(|v| v.text().trim().parse::<f64>().ok()).unwrap_or(100.0);
                                let rev = param_value(e, "reverse").map(|v| v.text().trim().eq_ignore_ascii_case("true")).unwrap_or(false);
                                speed.rate = sp.abs() / 100.0;
                                speed.reverse = rev || sp < 0.0;
                                if param_value(e, "frameblending").map(|v| v.text().trim().eq_ignore_ascii_case("true")).unwrap_or(false) {
                                    speed.frame_blend = FrameBlend::Blend;
                                }
                            }
                            "opacity" => look.opacity = param_value(e, "opacity").and_then(|v| v.text().trim().parse().ok()).filter(|o: &f64| *o != 100.0),
                            "basic" => {
                                if let Some(sv) = param_value(e, "scale").and_then(|v| v.text().trim().parse::<f64>().ok()).filter(|s| *s != 100.0) {
                                    look.scale = Some([sv, sv]);
                                }
                                look.rotation = param_value(e, "rotation").and_then(|v| v.text().trim().parse().ok()).filter(|r: &f64| *r != 0.0);
                                if let Some(c) = param_value(e, "center") {
                                    let hz = c.child_text("horiz").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
                                    let vt = c.child_text("vert").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
                                    if hz != 0.0 || vt != 0.0 {
                                        look.position = Some([0.5 + hz, 0.5 + vt]);
                                    }
                                }
                            }
                            "audiolevels" => {
                                if let Some(g) = param_value(e, "level").and_then(|v| v.text().trim().parse::<f64>().ok()).filter(|g| *g > 0.0) {
                                    let db = 20.0 * g.log10();
                                    if db.abs() > 1e-6 {
                                        look.volume_db = Some((db * 1e4).round() / 1e4);
                                    }
                                }
                            }
                            _ => warnings.push(format!("filter \"{eid}\" isn't imported")),
                        }
                    }
                    let content;
                    let mut zero = 0;
                    if is_gen {
                        let e = it.child("effect");
                        let eid = e.and_then(|e| e.child_text("effectid")).unwrap_or_default().to_lowercase();
                        if eid == "text" || eid.contains("text") {
                            let e = e.unwrap();
                            let text = param_value(e, "str").map(|v| v.text()).unwrap_or_default();
                            let mut style = TextStyle::default();
                            if let Some(f) = param_value(e, "fontname").map(|v| v.text()) {
                                style.font = f.trim().to_string();
                            }
                            if let Some(sz) = param_value(e, "fontsize").and_then(|v| v.text().trim().parse::<f64>().ok()) {
                                style.size = sz * 1080.0 / h.max(1) as f64;
                            }
                            style.align = match param_value(e, "fontalign").map(|v| v.text()).as_deref().map(str::trim) {
                                Some("1") => Align::Left,
                                Some("3") => Align::Right,
                                _ => Align::Center,
                            };
                            let pos = param_value(e, "origin")
                                .map(|v| [0.5 + v.child_text("horiz").and_then(|x| x.parse().ok()).unwrap_or(0.0), 0.5 + v.child_text("vert").and_then(|x| x.parse().ok()).unwrap_or(0.0)])
                                .unwrap_or([0.5, 0.5]);
                            content = XContent::Title(Title { text, style, position: pos, max_width: 1.0, anim_in: TextAnim::None, anim_out: TextAnim::None, anim_duration: Time::from_millis(400) });
                        } else if eid == "color" {
                            let v = e.and_then(|e| param_value(e, "fillcolor").or_else(|| param_value(e, "color")));
                            let ch = |n: &str| v.and_then(|v| v.child_text(n)).and_then(|x| x.parse::<f32>().ok()).unwrap_or(0.0) / 255.0;
                            content = XContent::Solid(Rgba { r: ch("red"), g: ch("green"), b: ch("blue"), a: v.map(|_| ch("alpha")).unwrap_or(1.0) });
                        } else {
                            warnings.push(format!("generator \"{eid}\" isn't imported"));
                            continue;
                        }
                    } else {
                        let Some(fe) = it.child("file") else {
                            warnings.push(format!("clip \"{name}\" has no file; skipped"));
                            continue;
                        };
                        let fid = fe.attr("id").unwrap_or("").to_string();
                        if !files.contains_key(&fid) {
                            let def = file_defs.get(&fid).copied().unwrap_or(fe);
                            let url = def.child_text("pathurl").unwrap_or_default();
                            let fname = def.child_text("name").unwrap_or_default();
                            let path = url_to_path(&url).filter(|p| !p.is_empty()).unwrap_or_else(|| fname.clone());
                            let path = if std::path::Path::new(&path).is_file() {
                                path
                            } else {
                                search_media(&[file_name(&path), &fname], opts).unwrap_or(path)
                            };
                            let mut m = XMedia::new(path.clone(), if fname.is_empty() { file_name(&path).to_string() } else { fname });
                            let frate = read_rate(def).unwrap_or(rate);
                            m.rate = def.path("media/video/samplecharacteristics").and_then(read_rate).or(Some(frate));
                            m.has_video = def.path("media/video").is_some();
                            let auds: Vec<&Element> = def.child("media").map(|md| md.children_named("audio").collect()).unwrap_or_default();
                            m.audio_streams = auds.len() as u32;
                            m.audio_channels = if auds.is_empty() { 0 } else { auds[0].child_text("channelcount").and_then(|v| v.parse().ok()).unwrap_or(2) };
                            m.audio_rate = auds.first().and_then(|a| a.path_text("samplecharacteristics/samplerate")).and_then(|v| v.parse().ok()).unwrap_or(48000);
                            if let Some(sc) = def.path("media/video/samplecharacteristics") {
                                if let (Some(wd), Some(ht)) = (sc.child_text("width").and_then(|v| v.parse().ok()), sc.child_text("height").and_then(|v| v.parse().ok())) {
                                    m.size = Some((wd, ht));
                                }
                            }
                            m.kind = if m.has_video { MediaKind::Video } else { MediaKind::Audio };
                            let tc = def
                                .child("timecode")
                                .and_then(|t| t.child_text("frame").and_then(|v| v.parse::<i64>().ok()).or_else(|| t.child_text("string").and_then(|s| tc_to_frames(&s, frate, None))))
                                .unwrap_or(0);
                            m.start_tc = Time::from_frames(tc, frate);
                            if let Some(d) = num(def, "duration") {
                                m.duration = Some(Time::from_frames(d, frate));
                            }
                            let mi = tl.media_index(m);
                            files.insert(fid.clone(), RFile { media: mi });
                        }
                        let rf = &files[&fid];
                        let stream = if video {
                            XStream::Video
                        } else {
                            let k = it.path_text("sourcetrack/trackindex").and_then(|v| v.parse::<u32>().ok()).unwrap_or(1);
                            XStream::Audio(k.saturating_sub(1))
                        };
                        // in/out cover the source low to high in both directions, transition
                        // overlaps included. Razor's source_in is the low end of the clip's own
                        // part: past the head overlap going forward, past the tail one reversed.
                        let overlap = if speed.reverse { tail } else { head };
                        let source_in = tf(src_in) + tf(overlap).scale(speed.rate);
                        zero = source_in.frame_round(rate);
                        if speed.reverse {
                            zero += ((en - st) as f64 * speed.rate).round() as i64;
                        }
                        content = XContent::Media { media: rf.media, source_in, speed: speed.clone(), stream };
                    }
                    let mut markers = Vec::new();
                    for mk in it.children_named("marker") {
                        let Some(i) = num(mk, "in") else { continue };
                        let o = num(mk, "out").unwrap_or(-1);
                        markers.push(XMarker {
                            time: tf(i - zero),
                            duration: if o > i { tf(o - i) } else { Time::ZERO },
                            name: mk.child_text("name").unwrap_or_default(),
                            note: mk.child_text("comment").unwrap_or_default(),
                            color: Label::None,
                            kind: MarkerKind::Standard,
                        });
                    }
                    let clip = XClip { name, start: tf(st), duration: tf(en) - tf(st), content, enabled: en_flag, link: None, markers, look, label: Label::None };
                    if let Some(id) = it.attr("id") {
                        where_is.insert(id.to_string(), (video, ti, xt.clips.len()));
                        let set: Vec<String> = it.children_named("link").filter_map(|l| l.child_text("linkclipref")).collect();
                        if set.len() > 1 {
                            link_sets.push(set);
                        }
                    }
                    xt.clips.push(clip);
                }
                // Transitions on this track.
                for (st, en, cut) in &tr_cuts {
                    let kind = if video { "razor.transition.cross_dissolve" } else { "razor.transition.audio_crossfade" };
                    xt.transitions.push(XTransition { at: tf(*cut), before: tf(*cut) - tf(*st), after: tf(*en) - tf(*cut), kind: kind.into() });
                }
                if video { tl.video.push(xt) } else { tl.audio.push(xt) }
            }
        }
        // Links.
        let mut next = 1;
        for set in link_sets {
            let members: Vec<(bool, usize, usize)> = set.iter().filter_map(|id| where_is.get(id).copied()).collect();
            if members.len() < 2 {
                continue;
            }
            let existing = members.iter().find_map(|&(v, t, c)| if v { tl.video[t].clips[c].link } else { tl.audio[t].clips[c].link });
            let l = existing.unwrap_or_else(|| {
                next += 1;
                next - 1
            });
            for (v, t, c) in members {
                let clip = if v { &mut tl.video[t].clips[c] } else { &mut tl.audio[t].clips[c] };
                clip.link = Some(l);
            }
        }
        for mk in s.children_named("marker") {
            let Some(i) = num(mk, "in") else { continue };
            let o = num(mk, "out").unwrap_or(-1);
            tl.markers.push(XMarker {
                time: tf(i),
                duration: if o > i { tf(o - i) } else { Time::ZERO },
                name: mk.child_text("name").unwrap_or_default(),
                note: mk.child_text("comment").unwrap_or_default(),
                color: Label::None,
                kind: MarkerKind::Standard,
            });
        }
        tl.sort();
        out.push(tl);
    }
    if out.is_empty() {
        return Err(anyhow!("no sequences in the XML"));
    }
    warnings.dedup();
    Ok((out, warnings))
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
