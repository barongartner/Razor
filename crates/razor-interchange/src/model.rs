//! The interchange timeline: a flat, format-neutral copy of one sequence. Every exporter
//! writes from it and every importer reads into it, so the Razor-specific work (flattening
//! nested and multicam clips, reading intrinsic effects, building a sequence with media, links
//! and transitions) happens once, here.
//!
//! Times are `Time` (flicks) in sequence time. Clip markers are clip-local, like Razor's.

use crate::fileurl::{file_name, path_key};
use razor_core::*;
use std::collections::HashMap;

/// One media file the timeline uses.
#[derive(Clone, Debug, PartialEq)]
pub struct XMedia {
    /// Absolute native path (`C:\...`), or whatever the source document had when it couldn't
    /// be turned into one.
    pub path: String,
    /// Display name (bin name in Razor, clip/asset name in other apps).
    pub name: String,
    pub kind: MediaKind,
    /// Length of the file. None when the document doesn't say; `Time::MAX` for stills.
    pub duration: Option<Time>,
    /// Timecode of the first frame (embedded camera timecode). Zero when none.
    pub start_tc: Time,
    /// Video frame rate when known.
    pub rate: Option<Rate>,
    /// Upright picture size when known.
    pub size: Option<(u32, u32)>,
    pub has_video: bool,
    /// Audio channels of the first stream (0 = no audio).
    pub audio_channels: u16,
    pub audio_rate: u32,
    /// Number of audio streams.
    pub audio_streams: u32,
}

impl XMedia {
    pub fn new(path: impl Into<String>, name: impl Into<String>) -> XMedia {
        XMedia {
            path: path.into(),
            name: name.into(),
            kind: MediaKind::Video,
            duration: None,
            start_tc: Time::ZERO,
            rate: None,
            size: None,
            has_video: true,
            audio_channels: 2,
            audio_rate: 48000,
            audio_streams: 1,
        }
    }
    pub fn has_audio(&self) -> bool {
        self.audio_channels > 0 && self.audio_streams > 0
    }
    pub fn is_still(&self) -> bool {
        self.kind == MediaKind::Image || self.duration == Some(Time::MAX)
    }
    pub fn file_name(&self) -> &str {
        file_name(&self.path)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum XStream {
    Video,
    /// Audio stream by position in the file's audio streams (0 = first audio stream).
    Audio(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum XContent {
    Media { media: usize, source_in: Time, speed: Speed, stream: XStream },
    Title(Title),
    /// Color matte.
    Solid(Rgba),
    /// Something the formats can't carry (shape, adjustment layer, other generators). Exported
    /// as a gap or placeholder, with a warning.
    Other(String),
}

/// Intrinsic look and level of a clip. None means the default.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct XLook {
    /// 0..100.
    pub opacity: Option<f64>,
    /// Center of the clip in normalized frame coordinates (0.5, 0.5 is the middle).
    pub position: Option<[f64; 2]>,
    /// Percent per axis.
    pub scale: Option<[f64; 2]>,
    /// Degrees, Razor's direction.
    pub rotation: Option<f64>,
    /// Left, top, right, bottom in percent of the source.
    pub crop: Option<[f64; 4]>,
    /// Razor fit mode when not the default `fit`.
    pub fit: Option<String>,
    pub volume_db: Option<f64>,
}

impl XLook {
    pub fn is_default(&self) -> bool {
        *self == XLook::default()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct XMarker {
    pub time: Time,
    pub duration: Time,
    pub name: String,
    pub note: String,
    pub color: Label,
    pub kind: MarkerKind,
}

#[derive(Clone, Debug, PartialEq)]
pub struct XClip {
    pub name: String,
    pub start: Time,
    pub duration: Time,
    pub content: XContent,
    pub enabled: bool,
    /// Clips with the same number were linked (video with its audio).
    pub link: Option<u32>,
    /// Clip-local time.
    pub markers: Vec<XMarker>,
    pub look: XLook,
    pub label: Label,
}

impl XClip {
    pub fn end(&self) -> Time {
        self.start + self.duration
    }
    pub fn range(&self) -> TimeRange {
        TimeRange::at(self.start, self.duration)
    }
    pub fn media(&self) -> Option<usize> {
        match &self.content {
            XContent::Media { media, .. } => Some(*media),
            _ => None,
        }
    }
    pub fn speed(&self) -> Option<&Speed> {
        match &self.content {
            XContent::Media { speed, .. } => Some(speed),
            _ => None,
        }
    }
    /// Source time shown at clip-local time `local`.
    pub fn source_at(&self, local: Time) -> Option<Time> {
        match &self.content {
            XContent::Media { source_in, speed, .. } => Some(speed.map(*source_in, local, self.duration)),
            _ => None,
        }
    }
    /// Constant speed this clip plays at (signed: negative is reverse). Speed ramps give their
    /// average.
    pub fn signed_rate(&self) -> f64 {
        match &self.content {
            XContent::Media { speed, .. } if !speed.remap.is_empty() => {
                let a = self.source_at(Time::ZERO).unwrap();
                let b = self.source_at(self.duration).unwrap();
                (b - a).0 as f64 / self.duration.0.max(1) as f64
            }
            XContent::Media { speed, .. } => {
                if speed.reverse { -speed.rate.abs() } else { speed.rate }
            }
            _ => 1.0,
        }
    }
    /// Lowest and highest source times the clip uses.
    pub fn source_extent(&self) -> Option<(Time, Time)> {
        let a = self.source_at(Time::ZERO)?;
        let b = self.source_at(self.duration)?;
        Some((a.min(b), a.max(b)))
    }
    /// Move the head by `d` (positive = later) keeping the picture under every remaining frame
    /// where it was. Same rules as Razor's trim.
    pub fn move_head(&mut self, d: Time) {
        self.start += d;
        self.duration -= d;
        if let XContent::Media { source_in, speed, .. } = &mut self.content {
            if !speed.remap.is_empty() {
                for k in &mut speed.remap {
                    k.t -= d;
                }
            } else if !speed.reverse {
                *source_in += d.scale(speed.rate);
            }
        }
        for m in &mut self.markers {
            m.time -= d;
        }
    }
    /// Move the tail by `d` (positive = longer).
    pub fn move_tail(&mut self, d: Time) {
        self.duration += d;
        if let XContent::Media { source_in, speed, .. } = &mut self.content {
            if speed.reverse && speed.remap.is_empty() {
                *source_in -= d.scale(speed.rate.abs());
            }
        }
    }
}

/// A transition on a cut. `before` is how far it reaches into the outgoing side, `after` into
/// the incoming side (OpenTimelineIO's in/out offsets).
#[derive(Clone, Debug, PartialEq)]
pub struct XTransition {
    pub at: Time,
    pub before: Time,
    pub after: Time,
    /// Razor registry id.
    pub kind: String,
}

impl XTransition {
    pub fn duration(&self) -> Time {
        self.before + self.after
    }
    pub fn range(&self) -> TimeRange {
        TimeRange::new(self.at - self.before, self.at + self.after)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct XTrack {
    pub name: String,
    /// False for hidden video tracks and muted audio tracks.
    pub enabled: bool,
    pub locked: bool,
    /// Sorted by start, never overlapping.
    pub clips: Vec<XClip>,
    pub transitions: Vec<XTransition>,
}

impl XTrack {
    pub fn new(name: impl Into<String>) -> XTrack {
        XTrack { name: name.into(), enabled: true, locked: false, clips: Vec::new(), transitions: Vec::new() }
    }
    pub fn sort(&mut self) {
        self.clips.sort_by_key(|c| c.start);
        self.transitions.sort_by_key(|t| t.at);
    }
    pub fn end(&self) -> Time {
        self.clips.iter().map(|c| c.end()).max().unwrap_or(Time::ZERO)
    }
    /// Index of the clip ending exactly at `t` and the one starting exactly at `t`.
    pub fn sides(&self, t: Time) -> (Option<usize>, Option<usize>) {
        let out = self.clips.iter().position(|c| c.end() == t);
        let inc = self.clips.iter().position(|c| c.start == t);
        (out, inc)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Timeline {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub rate: Rate,
    pub sample_rate: u32,
    pub channels: u16,
    pub media: Vec<XMedia>,
    /// V1 first.
    pub video: Vec<XTrack>,
    /// A1 first.
    pub audio: Vec<XTrack>,
    /// Sequence markers, sequence time.
    pub markers: Vec<XMarker>,
}

impl Timeline {
    pub fn new(name: impl Into<String>, width: u32, height: u32, rate: Rate) -> Timeline {
        Timeline {
            name: name.into(),
            width,
            height,
            rate,
            sample_rate: 48000,
            channels: 2,
            media: Vec::new(),
            video: Vec::new(),
            audio: Vec::new(),
            markers: Vec::new(),
        }
    }

    pub fn end(&self) -> Time {
        self.video.iter().chain(self.audio.iter()).map(|t| t.end()).max().unwrap_or(Time::ZERO)
    }

    /// Index of the media with this path, adding it when new.
    pub fn media_index(&mut self, m: XMedia) -> usize {
        let key = path_key(&m.path);
        if let Some(i) = self.media.iter().position(|x| path_key(&x.path) == key) {
            return i;
        }
        self.media.push(m);
        self.media.len() - 1
    }

    pub fn sort(&mut self) {
        for t in self.video.iter_mut().chain(self.audio.iter_mut()) {
            t.sort();
        }
        self.markers.sort_by_key(|m| m.time);
    }

    /// Put every transition's cut where formats that only know centered transitions (FCPXML,
    /// Premiere XML) expect it: half way through, rounded down to a frame. The picture doesn't
    /// change; the outgoing clip just ends later and the incoming one starts earlier (or the
    /// other way round), using the same handles the transition already used.
    pub fn center_transitions(&mut self) {
        let rate = self.rate;
        for t in self.video.iter_mut().chain(self.audio.iter_mut()) {
            for i in 0..t.transitions.len() {
                let x = t.transitions[i].clone();
                let n = x.duration().frame_round(rate);
                let start = x.at - x.before;
                let cut = start + Time::from_frames(n / 2, rate);
                if cut == x.at {
                    continue;
                }
                let (out, inc) = t.sides(x.at);
                // A fade at a head or tail has nothing to move; keep its cut where it is.
                if out.is_none() || inc.is_none() {
                    continue;
                }
                let d = cut - x.at;
                t.clips[out.unwrap()].move_tail(d);
                t.clips[inc.unwrap()].move_head(d);
                let y = &mut t.transitions[i];
                y.at = cut;
                y.before = cut - start;
                y.after = x.duration() - y.before;
            }
        }
    }

    /// Make every transition one Razor can hold exactly: centered on the cut, or starting or
    /// ending at it. Off-center ones get their cut moved to their start (same picture).
    pub fn razor_transitions(&mut self) {
        for t in self.video.iter_mut().chain(self.audio.iter_mut()) {
            for i in 0..t.transitions.len() {
                let x = t.transitions[i].clone();
                if x.before == Time::ZERO || x.after == Time::ZERO || x.before == x.after {
                    continue;
                }
                let (out, inc) = t.sides(x.at);
                let d = -x.before;
                if let Some(o) = out {
                    t.clips[o].move_tail(d);
                }
                if let Some(n) = inc {
                    t.clips[n].move_head(d);
                }
                let y = &mut t.transitions[i];
                y.at = x.at - x.before;
                y.before = Time::ZERO;
                y.after = x.duration();
            }
        }
    }

    /// Link clips on video and audio tracks that are clearly the same piece of one file: same
    /// media, timing, source and speed. EDL and OTIO have no links, so this restores them.
    pub fn auto_link(&mut self) {
        let mut next = self.video.iter().chain(self.audio.iter()).flat_map(|t| t.clips.iter()).filter_map(|c| c.link).max().map(|m| m + 1).unwrap_or(1);
        let (video, audio) = (&mut self.video, &mut self.audio);
        for vt in video.iter_mut() {
            for vc in vt.clips.iter_mut() {
                let XContent::Media { media, source_in, speed, stream: XStream::Video } = &vc.content else { continue };
                if vc.link.is_some() {
                    continue;
                }
                let mut found = false;
                for at in audio.iter_mut() {
                    for ac in at.clips.iter_mut() {
                        if ac.link.is_some() || ac.start != vc.start || ac.duration != vc.duration {
                            continue;
                        }
                        if let XContent::Media { media: m2, source_in: s2, speed: sp2, stream: XStream::Audio(_) } = &ac.content {
                            if m2 == media && s2 == source_in && sp2 == speed {
                                ac.link = Some(next);
                                found = true;
                            }
                        }
                    }
                }
                if found {
                    vc.link = Some(next);
                    next += 1;
                }
            }
        }
    }
}

/// Fills in real media info on import (razor-media implements this with its probe). Without
/// one, media info is made up from what the document says.
pub trait MediaProbe {
    fn probe(&self, path: &str) -> Option<MediaInfo>;
}

impl<F: Fn(&str) -> Option<MediaInfo>> MediaProbe for F {
    fn probe(&self, path: &str) -> Option<MediaInfo> {
        self(path)
    }
}

/// Options shared by every importer.
#[derive(Default)]
pub struct ImportOptions<'a> {
    pub probe: Option<&'a dyn MediaProbe>,
    /// Folders searched (three levels deep) for media the document names without a usable
    /// path (EDL clip names and reels, moved projects).
    pub search_dirs: Vec<std::path::PathBuf>,
    /// Frame rate for formats that don't carry one (EDL). Defaults to the project's default
    /// sequence rate, or 29.97 when the EDL says drop frame.
    pub rate: Option<Rate>,
    /// Frame size for formats that don't carry one. Defaults to the project's default.
    pub size: Option<(u32, u32)>,
    /// Folder of the document, for relative media paths.
    pub base_dir: Option<std::path::PathBuf>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MissingMedia {
    pub media: MediaId,
    pub path: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImportReport {
    pub sequences: Vec<SequenceId>,
    /// Media added to the bin.
    pub media_added: Vec<MediaId>,
    /// Media that was already in the project and got reused.
    pub media_reused: Vec<MediaId>,
    /// Files that aren't on disk (added offline; relink them).
    pub missing: Vec<MissingMedia>,
    /// Media the document pointed somewhere else, found by name in the search folders:
    /// (path in the document, path used).
    pub relinked: Vec<(String, String)>,
    /// Media whose info was made up because no probe was given or it failed. Probe these.
    pub unprobed: Vec<MediaId>,
    pub warnings: Vec<String>,
}

impl ImportReport {
    /// Add another import's results (documents with several timelines).
    pub fn merge(&mut self, mut o: ImportReport) {
        self.sequences.append(&mut o.sequences);
        self.media_added.append(&mut o.media_added);
        self.media_reused.append(&mut o.media_reused);
        self.missing.append(&mut o.missing);
        self.relinked.append(&mut o.relinked);
        self.unprobed.append(&mut o.unprobed);
        self.warnings.append(&mut o.warnings);
    }
}

/// Everything an exporter wrote, plus what it had to leave out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exported {
    pub text: String,
    pub warnings: Vec<String>,
}

fn warn_once(w: &mut Vec<String>, s: String) {
    if !w.contains(&s) {
        w.push(s);
    }
}

fn parse_media_tc(info: &MediaInfo) -> Time {
    let Some(tc) = info.timecode.as_deref() else { return Time::ZERO };
    let rate = info.video.as_ref().map(|v| v.rate).unwrap_or(Rate::FPS_30);
    crate::timecode::tc_to_time(tc, rate, None).unwrap_or(Time::ZERO)
}

fn xmedia_from(m: &MediaItem) -> XMedia {
    let info = &m.info;
    let a = info.audio.first();
    XMedia {
        path: m.path.clone(),
        name: m.name.clone(),
        kind: info.kind,
        duration: Some(info.duration),
        start_tc: parse_media_tc(info),
        rate: info.video.as_ref().map(|v| v.rate),
        size: info.display_size(),
        has_video: info.video.is_some(),
        audio_channels: a.map(|a| a.channels).unwrap_or(0),
        audio_rate: a.map(|a| a.sample_rate).unwrap_or(48000),
        audio_streams: info.audio.len() as u32,
    }
}

fn look_from(item: &Item, warnings: &mut Vec<String>) -> XLook {
    let mut l = XLook::default();
    let mut animated = false;
    let val = |e: &EffectInstance, n: &str, animated: &mut bool| -> Option<Value> {
        let p = e.param(n)?;
        if p.animated() {
            *animated = true;
        }
        Some(p.eval(Time::ZERO))
    };
    if let Some(e) = item.effect("razor.transform").filter(|e| e.enabled) {
        if let Some(Value::Vec2(p)) = val(e, "position", &mut animated) {
            if p != [0.5, 0.5] {
                l.position = Some(p);
            }
        }
        let s = val(e, "scale", &mut animated).map(|v| v.f()).unwrap_or(100.0);
        let sx = val(e, "scale_x", &mut animated).map(|v| v.f()).unwrap_or(100.0);
        let sy = val(e, "scale_y", &mut animated).map(|v| v.f()).unwrap_or(100.0);
        let sc = [s * sx / 100.0, s * sy / 100.0];
        if sc != [100.0, 100.0] {
            l.scale = Some(sc);
        }
        let r = val(e, "rotation", &mut animated).map(|v| v.f()).unwrap_or(0.0);
        if r != 0.0 {
            l.rotation = Some(r);
        }
        let c = ["crop_left", "crop_top", "crop_right", "crop_bottom"].map(|n| val(e, n, &mut animated).map(|v| v.f()).unwrap_or(0.0));
        if c != [0.0; 4] {
            l.crop = Some(c);
        }
        if let Some(Value::Choice(f)) = val(e, "fit", &mut animated) {
            if f != "fit" {
                l.fit = Some(f);
            }
        }
    }
    if let Some(e) = item.effect("razor.opacity").filter(|e| e.enabled) {
        let o = val(e, "opacity", &mut animated).map(|v| v.f()).unwrap_or(100.0);
        if o != 100.0 {
            l.opacity = Some(o);
        }
    }
    if let Some(e) = item.effect("razor.volume").filter(|e| e.enabled) {
        let v = val(e, "level", &mut animated).map(|v| v.f()).unwrap_or(0.0);
        if v != 0.0 {
            l.volume_db = Some(v);
        }
    }
    if animated {
        warn_once(warnings, "keyframed transform, opacity or volume exported as its value at each clip's first frame".into());
    }
    if item.effects.iter().any(|e| !matches!(e.kind.as_str(), "razor.transform" | "razor.opacity" | "razor.volume" | "razor.pan")) {
        warn_once(warnings, "clip effects other than transform, opacity and volume are not exported".into());
    }
    l
}

fn xmarker(m: &Marker) -> XMarker {
    XMarker { time: m.time, duration: m.duration, name: m.name.clone(), note: m.note.clone(), color: m.color, kind: m.kind }
}

struct Flattener<'a> {
    project: &'a Project,
    tl: Timeline,
    media_map: HashMap<MediaId, usize>,
    warnings: Vec<String>,
    links: HashMap<LinkId, u32>,
}

impl<'a> Flattener<'a> {
    fn media(&mut self, id: MediaId) -> Option<usize> {
        if let Some(&i) = self.media_map.get(&id) {
            return Some(i);
        }
        let m = self.project.media(id)?;
        let i = self.tl.media_index(xmedia_from(m));
        self.media_map.insert(id, i);
        Some(i)
    }

    fn link(&mut self, l: Option<LinkId>) -> Option<u32> {
        let l = l?;
        let n = self.links.len() as u32 + 1;
        Some(*self.links.entry(l).or_insert(n))
    }

    /// Clips for one item: usually one, several for a nested sequence.
    fn item_clips(&mut self, item: &Item, kind: TrackKind, depth: u32, out: &mut Vec<XClip>) {
        let look = look_from(item, &mut self.warnings);
        let base = |content: XContent, link: Option<u32>| XClip {
            name: item.name.clone(),
            start: item.start,
            duration: item.duration,
            content,
            enabled: item.enabled,
            link,
            markers: item.markers.iter().map(xmarker).collect(),
            look: look.clone(),
            label: item.label,
        };
        match &item.kind {
            ItemKind::Media { media, source_in, speed, stream } => {
                let Some(mi) = self.media(*media) else {
                    warn_once(&mut self.warnings, format!("clip \"{}\" points at media that isn't in the project; exported as a gap", item.name));
                    return;
                };
                let stream = match stream {
                    Stream::Video => XStream::Video,
                    Stream::Audio { index } => {
                        let ord = self
                            .project
                            .media(*media)
                            .and_then(|m| m.info.audio.iter().position(|a| a.stream_index == *index))
                            .unwrap_or(0);
                        XStream::Audio(ord as u32)
                    }
                };
                let link = self.link(item.link);
                out.push(base(XContent::Media { media: mi, source_in: *source_in, speed: speed.clone(), stream }, link));
            }
            ItemKind::Multicam { multicam, source_in, angle, audio_angle } => {
                let Some(mc) = self.project.multicam(*multicam) else {
                    warn_once(&mut self.warnings, format!("multicam clip \"{}\" is missing its multicam; exported as a gap", item.name));
                    return;
                };
                let a = if kind == TrackKind::Audio { audio_angle.unwrap_or(*angle) } else { *angle };
                let Some(ang) = mc.angles.get(a as usize) else { return };
                let Some(mi) = self.media(ang.media) else { return };
                warn_once(&mut self.warnings, "multicam clips exported as their active angle".into());
                let stream = if kind == TrackKind::Video { XStream::Video } else { XStream::Audio(0) };
                let link = self.link(item.link);
                out.push(base(XContent::Media { media: mi, source_in: *source_in + ang.offset, speed: Speed::default(), stream }, link));
            }
            ItemKind::Nested { sequence, source_in, speed } => {
                let Some(ns) = self.project.sequence(*sequence) else { return };
                if depth >= 8 {
                    warn_once(&mut self.warnings, "nested sequences deeper than 8 levels were cut off".into());
                    return;
                }
                if !speed.is_normal() {
                    warn_once(&mut self.warnings, format!("nested clip \"{}\" has a speed change; exported as a gap", item.name));
                    return;
                }
                let tracks = if kind == TrackKind::Video { &ns.video_tracks } else { &ns.audio_tracks };
                if tracks.iter().skip(1).any(|t| !t.items.is_empty()) {
                    warn_once(&mut self.warnings, format!("nested clip \"{}\": only its first {} track is exported", item.name, if kind == TrackKind::Video { "video" } else { "audio" }));
                }
                warn_once(&mut self.warnings, "nested sequences are flattened into their parent".into());
                let Some(t0) = tracks.first() else { return };
                let window = TimeRange::at(*source_in, item.duration);
                for inner in &t0.items {
                    let Some(r) = inner.range().intersect(window) else { continue };
                    let mut sub = Vec::new();
                    self.item_clips(inner, kind, depth + 1, &mut sub);
                    for mut c in sub {
                        // Trim to the window, then move into parent time.
                        let head = r.start - c.start;
                        if head > Time::ZERO {
                            c.move_head(head);
                        }
                        let tail = c.end() - r.end;
                        if tail > Time::ZERO {
                            c.move_tail(-tail);
                        }
                        c.start = c.start - *source_in + item.start;
                        c.markers.retain(|m| m.time >= Time::ZERO && m.time < c.duration);
                        c.link = None;
                        c.enabled &= item.enabled;
                        out.push(c);
                    }
                }
            }
            ItemKind::Title(t) => out.push(base(XContent::Title(t.clone()), None)),
            ItemKind::Generator(e) if e.kind == "razor.gen.solid" => {
                let c = e.get("color", Time::ZERO).map(|v| v.as_color()).unwrap_or(Rgba::BLACK);
                out.push(base(XContent::Solid(c), None));
            }
            ItemKind::Generator(e) => out.push(base(XContent::Other(e.kind.clone()), None)),
            ItemKind::Shape(_) => out.push(base(XContent::Other("shape".into()), None)),
            ItemKind::Adjustment => out.push(base(XContent::Other("adjustment layer".into()), None)),
        }
    }

    fn track(&mut self, t: &Track) -> XTrack {
        let mut xt = XTrack::new(t.name.clone());
        xt.enabled = !(t.hidden || t.muted);
        xt.locked = t.locked;
        for it in &t.items {
            let mut v = Vec::new();
            self.item_clips(it, t.kind, 0, &mut v);
            xt.clips.extend(v);
        }
        for x in &t.transitions {
            let r = x.range();
            xt.transitions.push(XTransition { at: x.at, before: x.at - r.start, after: r.end - x.at, kind: x.kind.clone() });
        }
        xt.sort();
        xt
    }
}

impl Timeline {
    /// Flat copy of a sequence for export. Nested sequences are flattened (first track only),
    /// multicam clips become their active angle. Warnings list what couldn't be carried.
    pub fn from_sequence(project: &Project, seq: SequenceId) -> Result<(Timeline, Vec<String>), EditError> {
        let s = project.seq(seq)?;
        let st = &s.settings;
        let mut tl = Timeline::new(s.name.clone(), st.width, st.height, st.rate);
        tl.sample_rate = st.sample_rate;
        tl.channels = st.channels;
        tl.markers = s.markers.iter().map(xmarker).collect();
        let mut f = Flattener { project, tl, media_map: HashMap::new(), warnings: Vec::new(), links: HashMap::new() };
        for t in &s.video_tracks {
            let x = f.track(t);
            f.tl.video.push(x);
        }
        for t in &s.audio_tracks {
            let x = f.track(t);
            f.tl.audio.push(x);
        }
        if !s.captions.is_empty() {
            warn_once(&mut f.warnings, "captions are not part of timeline exports; export them as SRT or WebVTT".into());
        }
        let mut tl = f.tl;
        tl.sort();
        Ok((tl, f.warnings))
    }
}

// ---------------------------------------------------------------------------------------------
// Import: interchange timeline to a Razor sequence.

/// Fastest speed a document can give a clip on import.
const MAX_SPEED: f64 = 1000.0;

/// Most audio streams a document can give one media file on import.
const MAX_AUDIO_STREAMS: u32 = 64;

fn make_info(x: &XMedia, used_end: Time) -> MediaInfo {
    let rate = x.rate.unwrap_or(Rate::FPS_30);
    let (w, h) = x.size.unwrap_or((1920, 1080));
    let video = x.has_video.then(|| VideoInfo { width: w, height: h, rate, bit_depth: 8, stream_index: 0, ..Default::default() });
    let first_audio = if x.has_video { 1 } else { 0 };
    let audio = if x.has_audio() {
        // The count comes from the document; a corrupt one must not allocate billions.
        (0..x.audio_streams.clamp(1, MAX_AUDIO_STREAMS))
            .map(|i| AudioInfo { stream_index: first_audio + i, sample_rate: x.audio_rate, channels: x.audio_channels, codec: String::new() })
            .collect()
    } else {
        Vec::new()
    };
    let duration = if x.is_still() { Time::MAX } else { x.duration.unwrap_or(used_end) };
    MediaInfo {
        kind: if x.is_still() { MediaKind::Image } else if x.has_video { MediaKind::Video } else { MediaKind::Audio },
        duration,
        video,
        audio,
        container: String::new(),
        creation_time: None,
        timecode: (x.start_tc != Time::ZERO).then(|| crate::timecode::time_to_tc(x.start_tc, rate, crate::timecode::can_drop(rate))),
        file_size: std::fs::metadata(&x.path).map(|m| m.len()).unwrap_or(0),
    }
}

fn resolve_path(p: &str, opts: &ImportOptions) -> String {
    let path = std::path::Path::new(p);
    if path.is_relative() && !p.is_empty() {
        if let Some(b) = &opts.base_dir {
            let j = b.join(path);
            if j.exists() {
                return j.to_string_lossy().into_owned();
            }
        }
    }
    p.to_string()
}

/// Look for a file by name under the search folders (three levels deep, capped).
pub(crate) fn search_media(names: &[&str], opts: &ImportOptions) -> Option<String> {
    let wanted: Vec<String> = names.iter().filter(|n| !n.is_empty()).map(|n| n.to_lowercase()).collect();
    if wanted.is_empty() {
        return None;
    }
    let mut budget = 20_000usize;
    fn walk(dir: &std::path::Path, depth: u32, wanted: &[String], budget: &mut usize) -> Option<String> {
        let rd = std::fs::read_dir(dir).ok()?;
        let mut subdirs = Vec::new();
        for e in rd.flatten() {
            if *budget == 0 {
                return None;
            }
            *budget -= 1;
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_lowercase();
            if p.is_dir() {
                subdirs.push(p);
                continue;
            }
            let stem = match name.rfind('.') {
                Some(i) if i > 0 => name[..i].to_string(),
                _ => name.clone(),
            };
            if wanted.iter().any(|w| *w == name || *w == stem) {
                return Some(p.to_string_lossy().into_owned());
            }
        }
        if depth > 0 {
            for d in subdirs {
                if let Some(f) = walk(&d, depth - 1, wanted, budget) {
                    return Some(f);
                }
            }
        }
        None
    }
    for d in &opts.search_dirs {
        if let Some(f) = walk(d, 3, &wanted, &mut budget) {
            return Some(f);
        }
    }
    None
}

fn unique_sequence_name(p: &Project, name: &str) -> String {
    let base = if name.trim().is_empty() { "Imported Sequence" } else { name.trim() };
    if !p.sequences.iter().any(|s| s.name == base) {
        return base.to_string();
    }
    (2..).map(|n| format!("{base} {n}")).find(|n| !p.sequences.iter().any(|s| s.name == *n)).unwrap()
}

fn is_auto_track_name(n: &str, prefix: char) -> bool {
    let mut c = n.chars();
    c.next() == Some(prefix) && c.as_str().parse::<u32>().is_ok()
}

impl Timeline {
    /// Add this timeline to the project as a new sequence, with its media added to the bin
    /// (or reused when the project already has the file). Call inside a `History` transaction.
    pub fn build(&self, project: &mut Project, opts: &ImportOptions) -> ImportReport {
        let mut tl = self.clone();
        // Speeds come from the document; a corrupt one (an M2 of 999999 fps, a time scalar of
        // 1e30) would overflow every source time computed from it.
        for c in tl.video.iter_mut().chain(tl.audio.iter_mut()).flat_map(|t| t.clips.iter_mut()) {
            if let XContent::Media { speed, .. } = &mut c.content {
                speed.rate = if speed.rate.is_finite() { speed.rate.clamp(-MAX_SPEED, MAX_SPEED) } else { 1.0 };
            }
        }
        tl.sort();
        tl.razor_transitions();
        let mut rep = ImportReport::default();

        // How much of each file the timeline uses, for files whose length nobody told us.
        let mut used_end = vec![Time::ZERO; tl.media.len()];
        let max_tr = tl.video.iter().chain(tl.audio.iter()).flat_map(|t| t.transitions.iter()).map(|x| x.duration()).max().unwrap_or(Time::ZERO);
        for c in tl.video.iter().chain(tl.audio.iter()).flat_map(|t| t.clips.iter()) {
            if let (Some(m), Some((_, hi))) = (c.media(), c.source_extent()) {
                used_end[m] = used_end[m].max(hi + max_tr);
            }
        }

        // Media.
        let mut ids: Vec<MediaId> = Vec::with_capacity(tl.media.len());
        for (i, x) in tl.media.iter().enumerate() {
            let mut path = resolve_path(&x.path, opts);
            // Moved media (another machine, a Mac path): look for the file name in the search
            // folders before calling it missing.
            if !std::path::Path::new(&path).is_file() && !opts.search_dirs.is_empty() {
                if let Some(found) = search_media(&[file_name(&path)], opts) {
                    rep.relinked.push((path.clone(), found.clone()));
                    path = found;
                }
            }
            let key = path_key(&path);
            if let Some(m) = project.media.iter().find(|m| path_key(&m.path) == key) {
                ids.push(m.id);
                rep.media_reused.push(m.id);
                continue;
            }
            let exists = std::path::Path::new(&path).is_file();
            let probed = if exists { opts.probe.and_then(|p| p.probe(&path)) } else { None };
            let id: MediaId = project.alloc();
            let info = match probed {
                Some(info) => info,
                None => {
                    rep.unprobed.push(id);
                    let mut xm = x.clone();
                    xm.path = path.clone();
                    make_info(&xm, used_end[i])
                }
            };
            let name = if x.name.is_empty() { file_name(&path).to_string() } else { x.name.clone() };
            if !exists {
                rep.missing.push(MissingMedia { media: id, path: path.clone(), name: name.clone() });
            }
            project.media.push(MediaItem {
                id,
                path,
                name,
                bin: None,
                info,
                proxy: None,
                label: Label::None,
                rating: Rating::None,
                notes: String::new(),
                analysis: Default::default(),
                offline: !exists,
                markers: Vec::new(),
                audio_role: None,
            });
            ids.push(id);
            rep.media_added.push(id);
        }

        // Sequence and tracks.
        let settings = SequenceSettings {
            width: tl.width,
            height: tl.height,
            rate: tl.rate,
            sample_rate: tl.sample_rate,
            channels: tl.channels,
            background: Rgba::BLACK,
            color: Default::default(),
        };
        let name = unique_sequence_name(project, &tl.name);
        let seq = project.add_sequence(name, settings);
        rep.sequences.push(seq);
        let (nv, na) = (tl.video.len().max(1), tl.audio.len().max(1));
        for kind in [TrackKind::Video, TrackKind::Audio] {
            let want = if kind == TrackKind::Video { nv } else { na };
            loop {
                let have = {
                    let s = project.sequence(seq).unwrap();
                    if kind == TrackKind::Video { s.video_tracks.len() } else { s.audio_tracks.len() }
                };
                if have >= want {
                    break;
                }
                project.add_track(seq, kind, None).expect("sequence exists");
            }
        }

        let mut links: HashMap<u32, LinkId> = HashMap::new();
        let mut markers = Vec::new();
        for m in &tl.markers {
            markers.push(Marker { id: project.alloc(), time: m.time, duration: m.duration, name: m.name.clone(), note: m.note.clone(), color: m.color, kind: m.kind });
        }

        // Build every item first (ids need &Project), then place them.
        type Placed = (TrackKind, usize, Item);
        let mut placed: Vec<Placed> = Vec::new();
        let mut track_meta: Vec<(TrackKind, usize, String, bool, bool, Vec<XTransition>)> = Vec::new();
        for (kind, list) in [(TrackKind::Video, &tl.video), (TrackKind::Audio, &tl.audio)] {
            for (ti, t) in list.iter().enumerate() {
                track_meta.push((kind, ti, t.name.clone(), t.enabled, t.locked, t.transitions.clone()));
                for c in &t.clips {
                    if c.duration <= Time::ZERO {
                        rep.warnings.push(format!("skipped clip \"{}\" with no length", c.name));
                        continue;
                    }
                    let Some(item) = build_item(project, c, kind, &ids, &mut links, &mut rep) else { continue };
                    placed.push((kind, ti, item));
                }
            }
        }

        // Work on a copy so ids can come from the project while tracks are being filled.
        let mut s = project.sequence(seq).unwrap().clone();
        s.markers = markers;
        let mut bumped = 0;
        for (kind, ti, item) in placed {
            let mut idx = ti;
            loop {
                let len = if kind == TrackKind::Video { s.video_tracks.len() } else { s.audio_tracks.len() };
                if idx >= len {
                    // Overlap pushed it past the last track: make one more.
                    let t = Track::new(project.alloc(), kind, format!("{}{}", if kind == TrackKind::Video { "V" } else { "A" }, len + 1));
                    if kind == TrackKind::Video { s.video_tracks.push(t) } else { s.audio_tracks.push(t) }
                }
                let list = if kind == TrackKind::Video { &mut s.video_tracks } else { &mut s.audio_tracks };
                let t = &mut list[idx];
                if !t.items.iter().any(|o| o.range().overlaps(item.range())) {
                    let pos = t.items.partition_point(|o| o.start < item.start);
                    t.items.insert(pos, item);
                    break;
                }
                idx += 1;
                bumped += 1;
            }
        }
        if bumped > 0 {
            rep.warnings.push(format!("{bumped} overlapping clips moved up to a free track"));
        }

        // Track settings and transitions.
        for (kind, ti, name, enabled, locked, transitions) in track_meta {
            let list = if kind == TrackKind::Video { &mut s.video_tracks } else { &mut s.audio_tracks };
            let t = &mut list[ti];
            let prefix = if kind == TrackKind::Video { 'V' } else { 'A' };
            if !name.is_empty() && !is_auto_track_name(&name, prefix) {
                t.name = name;
            }
            if !enabled {
                if kind == TrackKind::Video { t.hidden = true } else { t.muted = true }
            }
            t.locked = locked;
            for x in transitions {
                let on_edge = t.items.iter().any(|i| i.start == x.at || i.end() == x.at);
                if !on_edge || x.duration() <= Time::ZERO {
                    rep.warnings.push(format!("dropped a transition at {} that isn't on a cut", x.at));
                    continue;
                }
                let want = match kind {
                    TrackKind::Video => registry::EffectKind::Transition,
                    TrackKind::Audio => registry::EffectKind::AudioTransition,
                };
                let kind_id = match registry::get(&x.kind) {
                    Some(d) if d.kind == want => x.kind.clone(),
                    _ => {
                        let fallback = if kind == TrackKind::Video { "razor.transition.cross_dissolve" } else { "razor.transition.audio_crossfade" };
                        if x.kind != fallback {
                            warn_once(&mut rep.warnings, format!("transition \"{}\" imported as {fallback}", x.kind));
                        }
                        fallback.to_string()
                    }
                };
                let align = if x.before == Time::ZERO {
                    TransitionAlign::StartAtCut
                } else if x.after == Time::ZERO {
                    TransitionAlign::EndAtCut
                } else {
                    TransitionAlign::Center
                };
                let params = registry::get(&kind_id).map(|d| d.defaults()).unwrap_or_default();
                t.transitions.push(Transition { id: project.alloc(), kind: kind_id, at: x.at, duration: x.duration(), align, params });
            }
            t.sort();
        }
        *project.sequence_mut(seq).unwrap() = s;
        rep
    }
}

fn build_item(project: &Project, c: &XClip, kind: TrackKind, ids: &[MediaId], links: &mut HashMap<u32, LinkId>, rep: &mut ImportReport) -> Option<Item> {
    let video = kind == TrackKind::Video;
    let item_kind = match &c.content {
        XContent::Media { media, source_in, speed, stream } => {
            let mid = ids[*media];
            let st = match (stream, video) {
                (XStream::Video, true) => Stream::Video,
                (XStream::Audio(ord), false) => {
                    let m = project.media(mid)?;
                    let idx = m.info.audio.get(*ord as usize).or(m.info.audio.first()).map(|a| a.stream_index).unwrap_or(*ord);
                    Stream::Audio { index: idx }
                }
                _ => {
                    rep.warnings.push(format!("clip \"{}\" is on the wrong kind of track; skipped", c.name));
                    return None;
                }
            };
            ItemKind::Media { media: mid, source_in: *source_in, speed: speed.clone(), stream: st }
        }
        XContent::Title(t) if video => ItemKind::Title(t.clone()),
        XContent::Solid(col) if video => {
            let mut e = project.new_effect("razor.gen.solid")?;
            if let Some(p) = e.params.get_mut("color") {
                p.value = Value::Color(*col);
            }
            ItemKind::Generator(e)
        }
        XContent::Other(k) => {
            rep.warnings.push(format!("clip \"{}\" ({k}) can't be imported; skipped", c.name));
            return None;
        }
        _ => {
            rep.warnings.push(format!("clip \"{}\" is on the wrong kind of track; skipped", c.name));
            return None;
        }
    };
    let mut effects = project.intrinsic_effects(video, !video);
    apply_look(&mut effects, &c.look);
    let link = c.link.map(|l| *links.entry(l).or_insert_with(|| project.alloc()));
    Some(Item {
        id: project.alloc(),
        name: c.name.clone(),
        start: c.start,
        duration: c.duration,
        kind: item_kind,
        effects,
        enabled: c.enabled,
        link,
        group: None,
        label: c.label,
        markers: c
            .markers
            .iter()
            .map(|m| Marker { id: project.alloc(), time: m.time, duration: m.duration, name: m.name.clone(), note: m.note.clone(), color: m.color, kind: m.kind })
            .collect(),
    })
}

fn set(effects: &mut [EffectInstance], kind: &str, name: &str, v: Value) {
    if let Some(e) = effects.iter_mut().find(|e| e.kind == kind) {
        if let Some(p) = e.params.get_mut(name) {
            p.value = v;
        }
    }
}

fn apply_look(effects: &mut [EffectInstance], l: &XLook) {
    if let Some(p) = l.position {
        set(effects, "razor.transform", "position", Value::Vec2(p));
    }
    if let Some([x, y]) = l.scale {
        if (x - y).abs() < 1e-9 {
            set(effects, "razor.transform", "scale", Value::Float(x));
        } else {
            set(effects, "razor.transform", "scale_x", Value::Float(x));
            set(effects, "razor.transform", "scale_y", Value::Float(y));
        }
    }
    if let Some(r) = l.rotation {
        set(effects, "razor.transform", "rotation", Value::Float(r));
    }
    if let Some(c) = l.crop {
        for (n, v) in ["crop_left", "crop_top", "crop_right", "crop_bottom"].iter().zip(c) {
            set(effects, "razor.transform", n, Value::Float(v));
        }
    }
    if let Some(f) = &l.fit {
        set(effects, "razor.transform", "fit", Value::Choice(f.clone()));
    }
    if let Some(o) = l.opacity {
        set(effects, "razor.opacity", "opacity", Value::Float(o));
    }
    if let Some(v) = l.volume_db {
        set(effects, "razor.volume", "level", Value::Float(v));
    }
}

fn look_text(l: &XLook) -> String {
    let r = |v: f64| format!("{:.4}", v);
    let mut s = String::from("look[");
    if let Some(v) = l.opacity {
        s.push_str(&format!(" opacity={}", r(v)));
    }
    if let Some(p) = l.position {
        s.push_str(&format!(" pos={},{}", r(p[0]), r(p[1])));
    }
    if let Some(p) = l.scale {
        s.push_str(&format!(" scale={},{}", r(p[0]), r(p[1])));
    }
    if let Some(v) = l.rotation {
        s.push_str(&format!(" rot={}", r(v)));
    }
    if let Some(c) = l.crop {
        s.push_str(&format!(" crop={},{},{},{}", r(c[0]), r(c[1]), r(c[2]), r(c[3])));
    }
    if let Some(f) = &l.fit {
        s.push_str(&format!(" fit={f}"));
    }
    if let Some(v) = l.volume_db {
        s.push_str(&format!(" vol={}", r(v)));
    }
    s.push_str(" ]");
    s
}

/// One line per clip, transition and marker, with media by path and links renumbered in order
/// of appearance. Two timelines with the same summary have the same structure; tests compare
/// these so a failure shows a readable diff.
pub fn summary(tl: &Timeline) -> Vec<String> {
    let mut out = Vec::new();
    let mut link_ids: HashMap<u32, usize> = HashMap::new();
    let fr = |t: Time| -> String {
        let f = t.frame(tl.rate);
        if Time::from_frames(f, tl.rate) == t { format!("{f}") } else { format!("{f}+{}", (t - Time::from_frames(f, tl.rate)).0) }
    };
    out.push(format!("{} {}x{} {}/{}", tl.name, tl.width, tl.height, tl.rate.num, tl.rate.den));
    for (p, list) in [("V", &tl.video), ("A", &tl.audio)] {
        for (i, t) in list.iter().enumerate() {
            if t.clips.is_empty() && t.transitions.is_empty() {
                continue;
            }
            for c in &t.clips {
                let link = c.link.map(|l| {
                    let n = link_ids.len() + 1;
                    *link_ids.entry(l).or_insert(n)
                });
                let what = match &c.content {
                    XContent::Media { media, source_in, speed, stream } => format!(
                        "{} {:?} in={} rate={} rev={} remap={}",
                        tl.media[*media].path,
                        stream,
                        fr(*source_in),
                        speed.rate,
                        speed.reverse,
                        speed.remap.len()
                    ),
                    XContent::Title(t) => format!("title {:?}", t.text),
                    XContent::Solid(c) => format!("solid {}", c.to_hex()),
                    XContent::Other(k) => format!("other {k}"),
                };
                out.push(format!(
                    "{p}{} {}..{} {} en={} link={:?} {}{}",
                    i + 1,
                    fr(c.start),
                    fr(c.end()),
                    what,
                    c.enabled,
                    link,
                    if c.look.is_default() { String::new() } else { format!("{} ", look_text(&c.look)) },
                    c.markers.iter().map(|m| format!("[{} {:?} {}]", fr(m.time), m.kind, m.name)).collect::<String>()
                ));
            }
            for x in &t.transitions {
                out.push(format!("{p}{} transition {} at {} -{} +{}", i + 1, x.kind, fr(x.at), fr(x.before), fr(x.after)));
            }
        }
    }
    for m in &tl.markers {
        out.push(format!("marker {} {:?} {:?} {:?}", fr(m.time), m.kind, m.name, m.note));
    }
    out
}
