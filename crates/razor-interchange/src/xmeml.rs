//! Final Cut Pro 7 XML (xmeml version 4 or 5), the format Premiere Pro and Resolve import as
//! "XML".
//!
//! Layout follows FCP7: a sequence with `media/video/track` and `media/audio/track`,
//! `clipitem`s with `start`/`end` (record frames) and `in`/`out` (source frames), a full
//! `file` the first time a file appears and `<file id=".."/>` after that, `link`s tying video
//! to its audio, `transitionitem`s with alignment (`start` or `end` of a clip next to a
//! transition is -1, and its in/out run cut to cut), Time Remap for speed, Opacity, Basic
//! Motion and Audio Levels filters (keyframed or not), color mattes and text as generator
//! items, markers, and nested sequences: a `clipitem` holding the whole `<sequence>` (every
//! track) the first time and `<sequence id=".."/>` after that, the way Premiere writes them.
//!
//! Units, with sources:
//! - Basic Motion `center` (`horiz`, `vert`): Premiere writes and reads fractions with 0 at the
//!   center and the media's edges at -0.5 and 0.5; `vert` grows downward, like Premiere's
//!   Position. Premiere's own exports show this (OpenTimelineIO's `empty_name_tags.xml`
//!   sample, github.com/OpenTimelineIO/otio-fcp-adapter tests/sample_data, has
//!   `<horiz>0.00104165</horiz><vert>0.117593</vert>`, default `0 0`), and the Montage
//!   project's Premiere work (github.com/AtelierSuite/Montage pull 71) found the fraction is
//!   of the clip's own media size, not the sequence frame. Apple's FCP7 XML reference
//!   (developer.apple.com/library/archive, FinalCutPro_XML, Elements) instead calls these
//!   "scale values ranging from -100 to 100"; that is FCP7's convention and Premiere does not
//!   follow it. Razor writes Premiere's. Not verified against Adobe's own documentation (none
//!   published): the downward `vert` and clockwise-positive `rotation` (Premiere's UI).
//! - Basic Motion `scale` is percent, `rotation` degrees.
//! - Audio Levels `level` is linear gain, 1 = 0 dB, max 3.98109 (+12 dB) (Apple FCP7 XML
//!   reference, Topics: "Level expresses linear gain rather than decibels").
//! - Keyframe `when` counts frames in the same space as `in`/`out` (source frames). Apple's
//!   reference only says "an integer specifying the time location"; Premiere exports show
//!   keys starting at the clip's `in` (Montage pull 71). Razor measures from the source frame
//!   at the clip's first frame (the same zero its clip markers use). Keyframe easing isn't
//!   written (Premiere reads linear keys).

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
    /// The top timeline: media and compounds.
    tl: &'a Timeline,
    /// The sequence being written (the top one or a compound).
    part: &'a Timeline,
    w: XmlWriter,
    rate: Rate,
    files_written: Vec<bool>,
    seqs_written: Vec<bool>,
    warnings: Vec<String>,
    /// (track kind video?, track index, clip index) -> clipitem id, for the part being written.
    ids: HashMap<(bool, usize, usize), String>,
    next_clip: u32,
    next_gen: u32,
}

/// Linear gain Premiere's Audio Levels use.
fn db_to_gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

fn gain_to_db(g: f64) -> Option<f64> {
    (g > 0.0).then(|| ((20.0 * g.log10()) * 1e4).round() / 1e4)
}

impl<'a> W<'a> {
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

    /// A parameter with a static value or keyframes (`keys`: frame from the clip's zero,
    /// value text).
    #[allow(clippy::too_many_arguments)]
    fn param_keys(&mut self, id: &str, name: &str, min: Option<&str>, max: Option<&str>, value: &str, keys: &[(i64, String)], zero: i64) {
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
        for (f, v) in keys {
            self.w.open("keyframe", &[]);
            self.w.leaf("when", &[], &(zero + f).to_string());
            self.w.leaf("value", &[], v);
            self.w.close();
        }
        self.w.close();
    }

    fn param(&mut self, id: &str, name: &str, min: Option<&str>, max: Option<&str>, value: &str) {
        self.param_keys(id, name, min, max, value, &[], 0);
    }

    /// Center as Premiere writes it: offset from the middle in fractions of the clip's media
    /// size (`media`, the sequence frame for generated clips).
    fn center(&mut self, id: &str, name: &str, p: [f64; 2], keys: &[XKey<[f64; 2]>], zero: i64, media: (u32, u32)) {
        let (sw, sh) = (self.part.width as f64, self.part.height as f64);
        let (mw, mh) = (media.0.max(1) as f64, media.1.max(1) as f64);
        let conv = |p: [f64; 2]| [(p[0] - 0.5) * sw / mw, (p[1] - 0.5) * sh / mh];
        self.w.open("parameter", &[("authoringApp", "PremierePro")]);
        self.w.leaf("parameterid", &[], id);
        self.w.leaf("name", &[], name);
        let c = conv(p);
        self.w.open("value", &[]);
        self.w.leaf("horiz", &[], &fmt_num(c[0]));
        self.w.leaf("vert", &[], &fmt_num(c[1]));
        self.w.close();
        for k in keys {
            let c = conv(k.v);
            self.w.open("keyframe", &[]);
            self.w.leaf("when", &[], &(zero + self.f(k.t)).to_string());
            self.w.open("value", &[]);
            self.w.leaf("horiz", &[], &fmt_num(c[0]));
            self.w.leaf("vert", &[], &fmt_num(c[1]));
            self.w.close();
            self.w.close();
        }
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

    /// Speed, motion, opacity and level filters. `zero` is the source frame keyframes count
    /// from; `media` the clip's picture size for Basic Motion's center.
    fn filters(&mut self, c: &XClip, video: bool, zero: i64, media: (u32, u32)) {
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
        let k = &l.keys;
        let rf = |s: &Self, t: Time| s.f(t);
        let eased = [k.opacity.iter().map(|x| x.interp).collect::<Vec<_>>(), k.position.iter().map(|x| x.interp).collect(), k.scale.iter().map(|x| x.interp).collect(), k.rotation.iter().map(|x| x.interp).collect(), k.volume_db.iter().map(|x| x.interp).collect()];
        if eased.iter().flatten().any(|i| *i != Interp::Linear) {
            self.warn("keyframe easing isn't written to Premiere XML (keys are linear)");
        }
        if video && (l.position.is_some() || l.scale.is_some() || l.rotation.is_some() || !k.position.is_empty() || !k.scale.is_empty() || !k.rotation.is_empty()) {
            self.w.open("filter", &[]);
            self.effect_head("Basic Motion", "basic", "motion", "motion", "video");
            let s = l.scale.unwrap_or([100.0, 100.0]);
            if (s[0] - s[1]).abs() > 1e-9 || k.scale.iter().any(|x| (x.v[0] - x.v[1]).abs() > 1e-9) {
                self.warn("non-uniform scale written as its width scale");
            }
            let sk: Vec<(i64, String)> = k.scale.iter().map(|x| (rf(self, x.t), fmt_num(x.v[0]))).collect();
            self.param_keys("scale", "Scale", Some("0"), Some("1000"), &fmt_num(s[0]), &sk, zero);
            let rk: Vec<(i64, String)> = k.rotation.iter().map(|x| (rf(self, x.t), fmt_num(x.v))).collect();
            self.param_keys("rotation", "Rotation", Some("-8640"), Some("8640"), &fmt_num(l.rotation.unwrap_or(0.0)), &rk, zero);
            let pk = k.position.clone();
            self.center("center", "Center", l.position.unwrap_or([0.5, 0.5]), &pk, zero, media);
            self.w.close();
            self.w.close();
        }
        if video {
            if l.opacity.is_some() || !k.opacity.is_empty() {
                self.w.open("filter", &[]);
                self.effect_head("Opacity", "opacity", "motion", "motion", "video");
                let ok: Vec<(i64, String)> = k.opacity.iter().map(|x| (rf(self, x.t), fmt_num(x.v))).collect();
                self.param_keys("opacity", "opacity", Some("0"), Some("100"), &fmt_num(l.opacity.unwrap_or(100.0)), &ok, zero);
                self.w.close();
                self.w.close();
            }
            if l.crop.is_some() {
                self.warn("crop isn't written to Premiere XML");
            }
        } else if l.volume_db.is_some() || !k.volume_db.is_empty() {
            self.w.open("filter", &[]);
            self.effect_head("Audio Levels", "audiolevels", "audiolevels", "audiolevels", "audio");
            let vk: Vec<(i64, String)> = k.volume_db.iter().map(|x| (rf(self, x.t), fmt_gain(db_to_gain(x.v)))).collect();
            self.param_keys("level", "Level", Some("0"), Some("3.98109"), &fmt_gain(db_to_gain(l.volume_db.unwrap_or(0.0))), &vk, zero);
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

    /// `link` elements for this clip and every clip sharing its link number.
    fn links(&mut self, c: &XClip) {
        let Some(l) = c.link else { return };
        let part = self.part;
        let mut linked: Vec<(bool, usize, usize)> = Vec::new();
        for (vv, list) in [(true, &part.video), (false, &part.audio)] {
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

    fn track(&mut self, video: bool, ti: usize) {
        let tl = self.tl;
        let part = self.part;
        let t = if video { &part.video[ti] } else { &part.audio[ti] };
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
            let frame = (part.width, part.height);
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
                    self.filters(c, video, first, m.size.unwrap_or(frame));
                    self.links(c);
                    self.markers(&c.markers.clone(), first);
                    self.w.close();
                }
                XContent::Nested { seq, source_in } => {
                    let comp = &tl.compounds[*seq];
                    let first = self.f(*source_in);
                    let len = self.f(c.duration);
                    self.w.open("clipitem", &[("id", &id)]);
                    self.w.leaf("name", &[], &c.name);
                    self.w.leaf("enabled", &[], b(c.enabled));
                    self.w.leaf("duration", &[], &comp.end().frame_round(comp.rate).to_string());
                    write_rate(&mut self.w, self.rate);
                    self.w.leaf("start", &[], &start.to_string());
                    self.w.leaf("end", &[], &end.to_string());
                    self.w.leaf("in", &[], &first.to_string());
                    self.w.leaf("out", &[], &(first + len).to_string());
                    if video {
                        self.w.leaf("alphatype", &[], "none");
                    }
                    self.sequence(*seq);
                    self.filters(c, video, first, (comp.width, comp.height));
                    self.links(c);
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
                    self.param("fontsize", "Size", Some("0"), Some("1000"), &fmt_num(t_.style.size * part.height as f64 / 1080.0));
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
                    self.filters(c, true, 0, frame);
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
                    self.filters(c, true, 0, frame);
                    self.w.close();
                }
                _ => unreachable!("filtered before writing"),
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

    /// A compound as a nested `<sequence>`: all of it the first time, a reference after.
    fn sequence(&mut self, seq: usize) {
        let id = format!("sequence-{}", seq + 2);
        if self.seqs_written[seq] {
            self.w.empty("sequence", &[("id", &id)]);
            return;
        }
        self.seqs_written[seq] = true;
        let comp: &'a Timeline = &self.tl.compounds[seq];
        self.sequence_body(comp, &id);
    }

    fn sequence_body(&mut self, part: &'a Timeline, id: &str) {
        let saved = (self.part, std::mem::take(&mut self.ids), self.rate);
        self.part = part;
        self.rate = part.rate;
        for (video, list) in [(true, &part.video), (false, &part.audio)] {
            for (ti, tr) in list.iter().enumerate() {
                for ci in 0..tr.clips.len() {
                    self.next_clip += 1;
                    self.ids.insert((video, ti, ci), format!("clipitem-{}", self.next_clip));
                }
            }
        }
        let t = part;
        self.w.open("sequence", &[("id", id)]);
        self.w.leaf("name", &[], &t.name);
        self.w.leaf("duration", &[], &t.end().frame_round(t.rate).to_string());
        write_rate(&mut self.w, t.rate);
        self.timecode(0);
        self.w.leaf("in", &[], "-1");
        self.w.leaf("out", &[], "-1");
        self.w.open("media", &[]);
        self.w.open("video", &[]);
        self.w.open("format", &[]);
        self.w.open("samplecharacteristics", &[]);
        write_rate(&mut self.w, t.rate);
        self.w.leaf("width", &[], &t.width.to_string());
        self.w.leaf("height", &[], &t.height.to_string());
        self.w.leaf("anamorphic", &[], "FALSE");
        self.w.leaf("pixelaspectratio", &[], "square");
        self.w.leaf("fielddominance", &[], "none");
        self.w.close();
        self.w.close();
        for i in 0..t.video.len() {
            self.track(true, i);
        }
        self.w.close();
        self.w.open("audio", &[]);
        self.w.leaf("numOutputChannels", &[], &t.channels.to_string());
        self.w.open("format", &[]);
        self.w.open("samplecharacteristics", &[]);
        self.w.leaf("depth", &[], "16");
        self.w.leaf("samplerate", &[], &t.sample_rate.to_string());
        self.w.close();
        self.w.close();
        for i in 0..t.audio.len() {
            self.track(false, i);
        }
        self.w.close();
        self.w.close();
        let ms = t.markers.clone();
        self.markers(&ms, 0);
        self.w.close();
        self.part = saved.0;
        self.ids = saved.1;
        self.rate = saved.2;
    }
}

/// Linear gains need more digits than 6 to come back to the same dB.
fn fmt_gain(v: f64) -> String {
    let s = format!("{:.10}", v);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn fmt_num(v: f64) -> String {
    let s = format!("{:.6}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if s == "-0" { "0".into() } else { s }
}

/// Write a timeline as xmeml.
pub fn write(tl: &Timeline, opts: &XmemlOptions) -> Exported {
    let mut warnings = lossy_warnings(tl, Caps { keys: true, ..Caps::default() });
    let mut t = tl.clone();
    t.sort();
    t.flatten_multicam(&mut warnings);
    let parts = t.compounds.len();
    for i in 0..=parts {
        let p = if i == parts { &mut t } else { &mut t.compounds[i] };
        for tr in p.video.iter_mut().chain(p.audio.iter_mut()) {
            let n = tr.clips.len();
            tr.clips.retain(|c| c.content.is_plain() || matches!(c.content, XContent::Nested { .. }));
            if tr.clips.len() != n {
                warnings.push("shapes, adjustment layers and other generated clips can't go in Premiere XML; left out".to_string());
            }
        }
    }
    warnings.dedup();
    let mut w = W { tl: &t, part: &t, w: XmlWriter::new(), rate: t.rate, files_written: vec![false; t.media.len()], seqs_written: vec![false; t.compounds.len()], warnings, ids: HashMap::new(), next_clip: 0, next_gen: 0 };
    w.w.declaration(Some("xmeml"));
    w.w.open("xmeml", &[("version", &opts.version.to_string())]);
    w.sequence_body(&t, "sequence-1");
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
    // Frame counts; anything past MAX_DOC_TIME at 1000 fps is corruption.
    let v = e.child_text(k)?.parse::<f64>().ok()?;
    (v.is_finite() && v.abs() <= crate::timecode::MAX_DOC_TIME.secs() * 1000.0).then(|| v.round() as i64)
}

fn param_el<'a>(effect: &'a Element, id: &str) -> Option<&'a Element> {
    effect.children_named("parameter").find(|p| p.child_text("parameterid").as_deref() == Some(id) || p.child_text("name").map(|n| n.eq_ignore_ascii_case(id)).unwrap_or(false))
}

fn param_value<'a>(effect: &'a Element, id: &str) -> Option<&'a Element> {
    param_el(effect, id).and_then(|p| p.child("value"))
}

fn f64_of(v: &Element) -> Option<f64> {
    v.text().trim().parse::<f64>().ok()
}

/// Keyframes of a parameter: (frame `when`, value element).
fn keyframes<'a>(effect: &'a Element, id: &str) -> Vec<(i64, &'a Element)> {
    let Some(p) = param_el(effect, id) else { return Vec::new() };
    let mut v: Vec<(i64, &Element)> = p.children_named("keyframe").filter_map(|k| Some((num(k, "when")?, k.child("value")?))).collect();
    v.sort_by_key(|k| k.0);
    v
}

fn hv(v: &Element) -> [f64; 2] {
    [v.child_text("horiz").and_then(|x| x.parse().ok()).unwrap_or(0.0), v.child_text("vert").and_then(|x| x.parse().ok()).unwrap_or(0.0)]
}

/// Sequences that aren't nested inside a clip.
fn top_sequences<'a>(e: &'a Element, out: &mut Vec<&'a Element>) {
    for c in e.elements() {
        match c.name.as_str() {
            "sequence" => out.push(c),
            "clipitem" | "generatoritem" => {}
            _ => top_sequences(c, out),
        }
    }
}

struct XR<'a> {
    opts: &'a ImportOptions<'a>,
    default_rate: Rate,
    default_size: (u32, u32),
    file_defs: HashMap<String, &'a Element>,
    /// Sequence definitions by id (the full ones, with media).
    seq_defs: HashMap<String, &'a Element>,
    warnings: Vec<String>,
    /// The timeline being read: media and compounds live here.
    root: Timeline,
    files: HashMap<String, usize>,
    compounds: HashMap<String, Option<usize>>,
}

impl<'a> XR<'a> {
    fn warn(&mut self, s: String) {
        if !self.warnings.contains(&s) {
            self.warnings.push(s);
        }
    }

    fn file(&mut self, fe: &'a Element, rate: Rate) -> usize {
        let fid = fe.attr("id").unwrap_or("").to_string();
        if let Some(i) = self.files.get(&fid) {
            return *i;
        }
        let def = self.file_defs.get(&fid).copied().unwrap_or(fe);
        let url = def.child_text("pathurl").unwrap_or_default();
        let fname = def.child_text("name").unwrap_or_default();
        let path = url_to_path(&url).filter(|p| !p.is_empty()).unwrap_or_else(|| fname.clone());
        let path = if std::path::Path::new(&path).is_file() { path } else { search_media(&[file_name(&path), &fname], self.opts).unwrap_or(path) };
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
            .and_then(|t| t.child_text("frame").and_then(|v| v.parse::<i64>().ok()).and_then(|v| crate::timecode::sane_frames(v, frate)).or_else(|| t.child_text("string").and_then(|s| tc_to_frames(&s, frate, None))))
            .unwrap_or(0);
        m.start_tc = Time::from_frames(tc, frate);
        if let Some(d) = num(def, "duration") {
            m.duration = Some(Time::from_frames(d, frate));
        }
        let mi = self.root.media_index(m);
        self.files.insert(fid, mi);
        mi
    }

    /// A nested sequence, read once.
    fn compound(&mut self, se: &'a Element, depth: u32) -> Option<usize> {
        let id = se.attr("id").unwrap_or("").to_string();
        match self.compounds.get(&id) {
            Some(Some(i)) => return Some(*i),
            Some(None) => {
                self.warn("a sequence nested inside itself was left out".into());
                return None;
            }
            None => {}
        }
        if depth > 8 {
            self.warn("nested sequences deeper than 8 levels were left out".into());
            return None;
        }
        let def = if se.child("media").is_some() { se } else { self.seq_defs.get(&id).copied()? };
        if !id.is_empty() {
            self.compounds.insert(id.clone(), None);
        }
        let part = self.sequence(def, depth + 1);
        self.root.compounds.push(part);
        let i = self.root.compounds.len() - 1;
        if !id.is_empty() {
            self.compounds.insert(id, Some(i));
        }
        Some(i)
    }

    /// One sequence's tracks and markers (media and compounds go to `root`).
    fn sequence(&mut self, s: &'a Element, depth: u32) -> Timeline {
        let rate = if depth == 0 { self.opts.rate.or_else(|| read_rate(s)) } else { read_rate(s) }.unwrap_or(self.default_rate);
        let fmt = s.path("media/video/format/samplecharacteristics");
        let w = fmt.and_then(|f| f.child_text("width")).and_then(|v| v.parse().ok()).unwrap_or(self.default_size.0);
        let h = fmt.and_then(|f| f.child_text("height")).and_then(|v| v.parse().ok()).unwrap_or(self.default_size.1);
        let mut tl = Timeline::new(s.child_text("name").unwrap_or_else(|| "XML".into()), w, h, rate);
        if let Some(sr) = s.path_text("media/audio/format/samplecharacteristics/samplerate").and_then(|v| v.parse().ok()) {
            tl.sample_rate = sr;
        }
        if let Some(ch) = s.path_text("media/audio/numOutputChannels").and_then(|v| v.parse().ok()) {
            tl.channels = ch;
        }
        let tf = |f: i64| Time::from_frames(f, rate);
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
                    let mut speed = Speed::default();
                    for f in it.children_named("filter") {
                        let Some(e) = f.child("effect") else { continue };
                        if e.child_text("effectid").unwrap_or_default().eq_ignore_ascii_case("timeremap") {
                            let sp = param_value(e, "speed").and_then(f64_of).unwrap_or(100.0);
                            let rev = param_value(e, "reverse").map(|v| v.text().trim().eq_ignore_ascii_case("true")).unwrap_or(false);
                            speed.rate = sp.abs() / 100.0;
                            speed.reverse = rev || sp < 0.0;
                            if param_value(e, "frameblending").map(|v| v.text().trim().eq_ignore_ascii_case("true")).unwrap_or(false) {
                                speed.frame_blend = FrameBlend::Blend;
                            }
                        }
                    }
                    let content;
                    let mut zero = 0;
                    let mut media_size = (w, h);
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
                            if let Some(sz) = param_value(e, "fontsize").and_then(f64_of) {
                                style.size = sz * 1080.0 / h.max(1) as f64;
                            }
                            style.align = match param_value(e, "fontalign").map(|v| v.text()).as_deref().map(str::trim) {
                                Some("1") => Align::Left,
                                Some("3") => Align::Right,
                                _ => Align::Center,
                            };
                            let pos = param_value(e, "origin").map(|v| [0.5 + hv(v)[0], 0.5 + hv(v)[1]]).unwrap_or([0.5, 0.5]);
                            content = XContent::Title(Title { text, style, position: pos, max_width: 1.0, anim_in: TextAnim::None, anim_out: TextAnim::None, anim_duration: Time::from_millis(400) });
                        } else if eid == "color" {
                            let v = e.and_then(|e| param_value(e, "fillcolor").or_else(|| param_value(e, "color")));
                            let ch = |n: &str| v.and_then(|v| v.child_text(n)).and_then(|x| x.parse::<f32>().ok()).unwrap_or(0.0) / 255.0;
                            content = XContent::Solid(Rgba { r: ch("red"), g: ch("green"), b: ch("blue"), a: v.map(|_| ch("alpha")).unwrap_or(1.0) });
                        } else {
                            self.warn(format!("generator \"{eid}\" isn't imported"));
                            continue;
                        }
                    } else if let Some(se) = it.child("sequence") {
                        let Some(seq) = self.compound(se, depth) else { continue };
                        let c = &self.root.compounds[seq];
                        media_size = (c.width, c.height);
                        if !speed.is_normal() {
                            self.warn(format!("nested clip \"{name}\" has a speed change; imported at normal speed"));
                        }
                        zero = src_in + head;
                        content = XContent::Nested { seq, source_in: tf(zero) };
                    } else {
                        let Some(fe) = it.child("file") else {
                            self.warn(format!("clip \"{name}\" has no file; skipped"));
                            continue;
                        };
                        let mi = self.file(fe, rate);
                        if let Some(sz) = self.root.media[mi].size {
                            media_size = sz;
                        }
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
                        content = XContent::Media { media: mi, source_in, speed: speed.clone(), stream };
                    }
                    let look = self.look(it, zero, rate, media_size, (w, h));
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
                    let clip = XClip { name, start: tf(st), duration: tf(en) - tf(st), content, enabled: en_flag, link: None, markers, look, label: Label::None, effects: Vec::new() };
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
        tl
    }

    /// Opacity, Basic Motion and Audio Levels, keyframes included (`when` counts from `zero`).
    fn look(&mut self, it: &Element, zero: i64, rate: Rate, media: (u32, u32), frame: (u32, u32)) -> XLook {
        let mut look = XLook::default();
        let t = |when: i64| Time::from_frames(when - zero, rate);
        let (mw, mh) = (media.0.max(1) as f64, media.1.max(1) as f64);
        let (sw, sh) = (frame.0.max(1) as f64, frame.1.max(1) as f64);
        let pos = |c: [f64; 2]| {
            let r = |v: f64| (v * 1e10).round() / 1e10;
            [r(0.5 + c[0] * mw / sw), r(0.5 + c[1] * mh / sh)]
        };
        for f in it.children_named("filter") {
            let Some(e) = f.child("effect") else { continue };
            let eid = e.child_text("effectid").unwrap_or_default().to_lowercase();
            match eid.as_str() {
                "timeremap" => {}
                "opacity" => {
                    look.opacity = param_value(e, "opacity").and_then(f64_of).filter(|o| *o != 100.0);
                    look.keys.opacity = keyframes(e, "opacity").into_iter().filter_map(|(w, v)| Some(XKey { t: t(w), v: f64_of(v)?, interp: Interp::Linear })).collect();
                }
                "basic" => {
                    if let Some(sv) = param_value(e, "scale").and_then(f64_of).filter(|s| *s != 100.0) {
                        look.scale = Some([sv, sv]);
                    }
                    look.rotation = param_value(e, "rotation").and_then(f64_of).filter(|r| *r != 0.0);
                    if let Some(c) = param_value(e, "center") {
                        let c = hv(c);
                        if c != [0.0, 0.0] {
                            look.position = Some(pos(c));
                        }
                    }
                    look.keys.scale = keyframes(e, "scale").into_iter().filter_map(|(w, v)| f64_of(v).map(|s| XKey { t: t(w), v: [s, s], interp: Interp::Linear })).collect();
                    look.keys.rotation = keyframes(e, "rotation").into_iter().filter_map(|(w, v)| f64_of(v).map(|r| XKey { t: t(w), v: r, interp: Interp::Linear })).collect();
                    look.keys.position = keyframes(e, "center").into_iter().map(|(w, v)| XKey { t: t(w), v: pos(hv(v)), interp: Interp::Linear }).collect();
                }
                "audiolevels" => {
                    if let Some(db) = param_value(e, "level").and_then(f64_of).and_then(gain_to_db).filter(|d| d.abs() > 1e-6) {
                        look.volume_db = Some(db);
                    }
                    look.keys.volume_db = keyframes(e, "level").into_iter().filter_map(|(w, v)| Some(XKey { t: t(w), v: f64_of(v).and_then(gain_to_db)?, interp: Interp::Linear })).collect();
                }
                _ => self.warn(format!("filter \"{eid}\" isn't imported")),
            }
        }
        // Animated properties: the static value is the first key's.
        if let Some(k) = look.keys.position.first() {
            look.position = Some(k.v);
        }
        if let Some(k) = look.keys.scale.first() {
            look.scale = Some(k.v);
        }
        if let Some(k) = look.keys.rotation.first() {
            look.rotation = Some(k.v);
        }
        if let Some(k) = look.keys.opacity.first() {
            look.opacity = Some(k.v);
        }
        if let Some(k) = look.keys.volume_db.first() {
            look.volume_db = Some(k.v);
        }
        look
    }
}

/// Read the sequences in an xmeml document.
pub fn read(text: &str, project: &Project, opts: &ImportOptions) -> Result<(Vec<Timeline>, Vec<String>)> {
    let root = parse(text)?;
    if root.name != "xmeml" {
        bail!("not a Final Cut Pro 7 / Premiere XML document (root is <{}>)", root.name);
    }
    // Files and sequences can be defined anywhere in the document and referenced by id later.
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
    let mut seq_defs: HashMap<String, &Element> = HashMap::new();
    let mut all_seqs = Vec::new();
    root.descendants_named("sequence", &mut all_seqs);
    for s in &all_seqs {
        if let (Some(id), true) = (s.attr("id"), s.child("media").is_some()) {
            seq_defs.entry(id.to_string()).or_insert(s);
        }
    }
    let mut tops = Vec::new();
    top_sequences(&root, &mut tops);
    let ds = &project.settings.default_sequence;
    let mut r = XR {
        opts,
        default_rate: ds.rate,
        default_size: (ds.width, ds.height),
        file_defs,
        seq_defs,
        warnings: Vec::new(),
        root: Timeline::new("", 0, 0, ds.rate),
        files: HashMap::new(),
        compounds: HashMap::new(),
    };
    let mut out = Vec::new();
    for s in tops.iter().take(64) {
        if s.child("media").is_none() {
            continue;
        }
        r.root = Timeline::new("", 0, 0, ds.rate);
        r.files.clear();
        r.compounds.clear();
        let part = r.sequence(s, 0);
        let mut tl = std::mem::replace(&mut r.root, Timeline::new("", 0, 0, ds.rate));
        let (media, compounds) = (std::mem::take(&mut tl.media), std::mem::take(&mut tl.compounds));
        tl = part;
        tl.media = media;
        tl.compounds = compounds;
        tl.sort();
        out.push(tl);
    }
    if out.is_empty() {
        return Err(anyhow!("no sequences in the XML"));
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
