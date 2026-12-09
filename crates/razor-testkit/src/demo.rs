//! Demo projects built from library media through the normal `Project` ops, so they're the
//! kind of project a person would make in the app. They build from the manifest compiled into
//! this crate, so they work without the library; media is marked offline when the file isn't
//! on this machine.
//!
//! | Kind | What |
//! |---|---|
//! | `Reel` | 29.4 s vertical reel: 7 clips on V1 (phone HEVC, 60p, green screen, talking head, shake, cuts, a still), an alpha lower third on V2, titles on V3, clip audio on A1, music on A2 ducked under the talking head, dissolves, fades, chapter, todo and beat markers |
//! | `Multicam` | 46 s 1080p edit of the four-angle event: a multicam clip cut between angles on V1, angle A's audio on A1, clap markers |
//! | `ThreeLayers` | 30 s of three 1080p30 H.264 multicam angles stacked (full frame plus two half-size picture-in-pictures), in sync, for the playback target |
//! | `Captions` | the 70.7 s talking head with burned-in captions built from its word transcript, music under it, markers on filler words and dead air |
//! | `Long` | a 60 minute 1080p timeline with exactly 3000 items on 3 video and 2 audio tracks, plus transitions and 360 markers, for performance tests |

use crate::library::{self, Asset};
use crate::{id, truth};
use razor_core::ops::PlaceMode;
use razor_core::*;
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum DemoKind {
    Reel,
    Multicam,
    Captions,
    Long,
    ThreeLayers,
}

impl DemoKind {
    pub const ALL: [DemoKind; 5] = [DemoKind::Reel, DemoKind::Multicam, DemoKind::Captions, DemoKind::Long, DemoKind::ThreeLayers];
}

/// A demo project plus handles tests usually want.
pub struct Demo {
    pub project: Project,
    pub sequence: SequenceId,
    /// Library asset id to the project's media id.
    pub media: BTreeMap<String, MediaId>,
}

impl Demo {
    pub fn seq(&self) -> &Sequence {
        self.project.sequence(self.sequence).expect("demo sequence")
    }
    /// Video track by index (0 is V1).
    pub fn v(&self, i: usize) -> TrackId {
        self.seq().video_tracks[i].id
    }
    /// Audio track by index (0 is A1).
    pub fn a(&self, i: usize) -> TrackId {
        self.seq().audio_tracks[i].id
    }
    /// Number of items on every track.
    pub fn item_count(&self) -> usize {
        self.seq().items().count()
    }
    pub fn media_id(&self, asset: &str) -> MediaId {
        self.media[asset]
    }
}

pub fn demo_project(kind: DemoKind) -> Project {
    demo(kind).project
}

pub fn demo(kind: DemoKind) -> Demo {
    match kind {
        DemoKind::Reel => reel(),
        DemoKind::Multicam => multicam(),
        DemoKind::Captions => captions(),
        DemoKind::Long => long(),
        DemoKind::ThreeLayers => three_layers(),
    }
}

const FPS: Rate = Rate::FPS_30;

/// Seconds to the nearest 30 fps frame.
fn sec(s: f64) -> Time {
    Time::from_secs(s).round_frame(FPS)
}

fn lib_asset(asset_id: &str) -> &'static Asset {
    library::asset(asset_id).unwrap_or_else(|| panic!("no library asset `{asset_id}` in the manifest"))
}

/// Add a library file to the project's bin with the `MediaInfo` a correct importer reads from
/// it. Offline when the file isn't on this machine. The talking head and its voice come with
/// their transcript already marked done (pointing at the truth file).
pub fn add_media(p: &mut Project, asset_id: &str) -> MediaId {
    let a = lib_asset(asset_id);
    let path = library::expected_path(a);
    let mid: MediaId = p.alloc();
    let mut analysis = serde_json::Map::new();
    if let Some(t) = a.truth.iter().find(|t| t.ends_with(".transcript.json")) {
        let tp = match library::library() {
            Some(l) => l.file(t),
            None => library::join(&library::root(), t),
        };
        analysis.insert("transcript".into(), json!({"path": tp.to_string_lossy(), "status": "done"}));
    }
    // Built through serde so fields other crates add to MediaItem later (with defaults) don't
    // break this.
    let item: MediaItem = serde_json::from_value(json!({
        "id": mid,
        "path": path.to_string_lossy(),
        "name": a.name(),
        "bin": null,
        "info": a.media_info,
        "analysis": analysis,
        "offline": !path.is_file(),
    }))
    .expect("media item from manifest");
    p.media.push(item);
    mid
}

fn new_project(name: &str, width: u32, height: u32) -> (Project, SequenceId) {
    let mut p = Project::new(name);
    let seq = p.active_sequence.expect("new project has a sequence");
    let s = p.sequence_mut(seq).unwrap();
    s.name = name.to_string();
    s.settings.width = width;
    s.settings.height = height;
    s.settings.rate = FPS;
    p.settings.default_sequence = s.settings.clone();
    (p, seq)
}

struct Builder {
    p: Project,
    seq: SequenceId,
    media: BTreeMap<String, MediaId>,
}

impl Builder {
    fn new(name: &str, width: u32, height: u32) -> Builder {
        let (p, seq) = new_project(name, width, height);
        Builder { p, seq, media: BTreeMap::new() }
    }
    fn m(&mut self, asset_id: &str) -> MediaId {
        if let Some(m) = self.media.get(asset_id) {
            return *m;
        }
        let m = add_media(&mut self.p, asset_id);
        self.media.insert(asset_id.to_string(), m);
        m
    }
    fn v(&self, i: usize) -> TrackId {
        self.p.sequence(self.seq).unwrap().video_tracks[i].id
    }
    fn a(&self, i: usize) -> TrackId {
        self.p.sequence(self.seq).unwrap().audio_tracks[i].id
    }
    fn add_video_track(&mut self) -> TrackId {
        self.p.add_track(self.seq, TrackKind::Video, None).expect("add track")
    }
    /// A clip from `src_in` (source seconds) lasting `dur` at timeline `at`, video on `vt` and
    /// audio on `at_track`. Returns [video, audio...] ids that were placed.
    fn clip(&mut self, asset_id: &str, src_in: f64, dur: Time, at: Time, vt: Option<TrackId>, atr: Option<TrackId>) -> Vec<ItemId> {
        let m = self.m(asset_id);
        let range = TimeRange::at(Time::from_secs(src_in), dur);
        self.p.add_clip(self.seq, m, Some(range), at, vt, atr, PlaceMode::Overwrite).unwrap_or_else(|e| panic!("add {asset_id}: {e}"))
    }
    fn effect_id(&self, item: ItemId, kind: &str) -> EffectId {
        self.p.sequence(self.seq).unwrap().item(item).and_then(|i| i.effect(kind)).map(|e| e.id).unwrap_or_else(|| panic!("{item} has no {kind}"))
    }
    fn set(&mut self, item: ItemId, kind: &str, name: &str, v: Value) {
        let e = self.effect_id(item, kind);
        self.p.set_param(self.seq, item, e, name, v, None).unwrap_or_else(|err| panic!("{kind}.{name}: {err}"));
    }
    fn key(&mut self, item: ItemId, kind: &str, name: &str, local: Time, v: Value) {
        let e = self.effect_id(item, kind);
        self.p.set_keyframe(self.seq, item, e, name, local, v, Interp::Linear).unwrap_or_else(|err| panic!("{kind}.{name} key: {err}"));
    }
    fn fill(&mut self, item: ItemId) {
        self.set(item, "razor.transform", "fit", Value::Choice("fill".into()));
    }
    fn effect(&mut self, item: ItemId, kind: &str) -> EffectId {
        self.p.add_effect(self.seq, item, kind, None).unwrap_or_else(|e| panic!("add {kind}: {e}"))
    }
    #[allow(clippy::too_many_arguments)]
    fn title(&mut self, track: TrackId, text: &str, start: Time, dur: Time, pos: [f64; 2], size: f64, anim_in: &str) -> ItemId {
        let style = TextStyle { size, ..TextStyle::default() };
        let id: ItemId = self.p.alloc();
        let item: Item = serde_json::from_value(json!({
            "id": id,
            "name": text,
            "start": start,
            "duration": dur,
            "kind": {"type": "title", "text": text, "style": style, "position": pos, "max_width": 0.9,
                     "anim_in": anim_in, "anim_out": "fade", "anim_duration": Time::from_millis(400)},
            "effects": self.p.intrinsic_effects(true, false),
        }))
        .expect("title item");
        self.p.place_item(self.seq, track, item, PlaceMode::Overwrite).expect("place title")
    }
    fn marker(&mut self, t: Time, name: &str, kind: MarkerKind, color: Label) -> MarkerId {
        self.p.add_marker(self.seq, t, name, kind, color).expect("marker")
    }
    fn transition(&mut self, track: TrackId, at: Time, kind: &str, dur: Time, align: TransitionAlign) {
        self.p.add_transition(self.seq, track, at, kind, dur, align).unwrap_or_else(|e| panic!("{kind} at {at}: {e}"));
    }
    fn done(self) -> Demo {
        Demo { project: self.p, sequence: self.seq, media: self.media }
    }
}

fn item_marker(p: &Project, t: Time, name: &str) -> Marker {
    serde_json::from_value(json!({"id": p.alloc::<MarkerId>(), "time": t, "name": name, "kind": "standard", "color": "yellow"})).expect("marker")
}

/// The 3-track vertical reel.
fn reel() -> Demo {
    let mut b = Builder::new("Demo Reel", 1080, 1920);
    let (v1, a1, a2) = (b.v(0), b.a(0), b.a(1));
    let v2 = b.v(1);
    let v3 = b.add_video_track();

    // V1 and A1: seven clips back to back, 29.4 s.
    let c1 = b.clip(id::IPHONE_HEVC_4K_VERTICAL, 1.0, sec(4.0), sec(0.0), Some(v1), Some(a1));
    let c2 = b.clip(id::IPHONE_H264_1080P60, 2.0, sec(4.0), sec(4.0), Some(v1), Some(a1));
    b.fill(c2[0]);
    let c3 = b.clip(id::GREEN_SCREEN, 1.0, sec(3.0), sec(8.0), Some(v1), Some(a1));
    b.fill(c3[0]);
    let c4 = b.clip(id::TALKING_HEAD, 0.6, sec(5.4), sec(11.0), Some(v1), Some(a1));
    let c5 = b.clip(id::SHAKY, 0.5, sec(4.0), sec(16.4), Some(v1), Some(a1));
    b.fill(c5[0]);
    let cc = b.effect(c5[0], "razor.color.basic");
    b.p.set_param(b.seq, c5[0], cc, "exposure", Value::Float(0.3), None).expect("exposure");
    let c6 = b.clip(id::SCENE_CUTS, 2.0, sec(6.0), sec(20.4), Some(v1), Some(a1));
    b.fill(c6[0]);
    let c7 = b.clip(id::STILL_4K_PNG, 0.0, sec(3.0), sec(26.4), Some(v1), Some(a1));
    b.fill(c7[0]);
    let blur = b.effect(c7[0], "razor.blur.gaussian");
    b.p.set_keyframe(b.seq, c7[0], blur, "radius", Time::ZERO, Value::Float(0.0), Interp::EaseIn).expect("blur key");
    b.p.set_keyframe(b.seq, c7[0], blur, "radius", sec(3.0), Value::Float(40.0), Interp::Linear).expect("blur key");
    let _ = (c1, c3);

    // Dissolves on the cuts with handles, fade in and out, an audio crossfade on the first cut.
    for t in [4.0, 8.0, 16.4, 20.4] {
        b.transition(v1, sec(t), "razor.transition.cross_dissolve", sec(0.5), TransitionAlign::Center);
    }
    b.transition(v1, sec(0.0), "razor.transition.cross_dissolve", sec(0.5), TransitionAlign::StartAtCut);
    b.transition(v1, sec(29.4), "razor.transition.cross_dissolve", sec(1.0), TransitionAlign::EndAtCut);
    b.transition(a1, sec(4.0), "razor.transition.audio_crossfade", Time::from_millis(250), TransitionAlign::Center);

    // A2: music from its first beat, ducked under the talking head, faded out.
    let mus = b.clip(id::MUSIC_120_WAV, 0.5, sec(29.4), sec(0.0), None, Some(a2))[0];
    for (t, db) in [(0.0, -6.0), (10.7, -6.0), (11.0, -18.0), (16.4, -18.0), (16.7, -6.0), (27.4, -6.0), (29.4, -60.0)] {
        b.key(mus, "razor.volume", "level", sec(t), Value::Float(db));
    }

    // V2: the alpha lower third over the 60p clip.
    let lt = b.clip(id::ALPHA_PRORES_4444, 0.0, sec(4.0), sec(4.0), Some(v2), None)[0];
    b.set(lt, "razor.opacity", "opacity", Value::Float(90.0));
    b.set(lt, "razor.transform", "position", Value::Vec2([0.5, 0.72]));

    // V3: titles.
    b.title(v3, "SATURDAY REEL", sec(0.0), sec(3.0), [0.5, 0.2], 140.0, "pop");
    b.title(v3, "DROP YOUR CLIPS", sec(11.5), sec(2.5), [0.5, 0.15], 90.0, "slide_up");
    b.title(v3, "MUSTANGS WIN", sec(26.6), sec(2.8), [0.5, 0.5], 150.0, "typewriter");

    // Markers: chapters, a todo, a beat marker on every downbeat, one clip marker.
    b.marker(sec(0.0), "Intro", MarkerKind::Chapter, Label::Cyan);
    b.marker(sec(11.0), "Talking", MarkerKind::Chapter, Label::Cyan);
    b.marker(sec(16.4), "Highlights", MarkerKind::Chapter, Label::Cyan);
    b.marker(sec(20.4), "Check color", MarkerKind::Todo, Label::Red);
    let beats = truth::music_120();
    for d in beats.downbeats.iter().map(|d| d - 0.5).filter(|d| *d < 29.4) {
        b.marker(sec(d), "Bar", MarkerKind::Beat, Label::Yellow);
    }
    let mk = item_marker(&b.p, sec(2.0), "um");
    b.p.update_item(b.seq, c4[0], |it| it.markers.push(mk)).expect("clip marker");
    b.done()
}

/// The four-angle multicam edit.
fn multicam() -> Demo {
    let mut b = Builder::new("Demo Multicam", 1920, 1080);
    let t = truth::multicam();
    let cams: Vec<MediaId> = id::CAMS.iter().map(|c| b.m(c)).collect();
    let mc: MulticamId = b.p.alloc();
    let angles: Vec<serde_json::Value> = id::CAMS
        .iter()
        .zip(&cams)
        .zip(&t.angles)
        .map(|((cid, m), at)| json!({"name": lib_asset(cid).name(), "media": m, "offset": Time::from_secs(at.offset)}))
        .collect();
    let multicam: Multicam = serde_json::from_value(json!({
        "id": mc, "name": "Saturday Game", "angles": angles, "duration": sec(t.duration),
    }))
    .expect("multicam");
    b.p.multicams.push(multicam);

    let (v1, a1) = (b.v(0), b.a(0));
    // (event start, event end, angle): every range sits inside that angle's coverage.
    let cuts = [
        (0.0, 4.0, 0),
        (4.0, 7.5, 2),
        (7.5, 12.0, 1),
        (12.0, 14.0, 3),
        (14.0, 20.0, 0),
        (20.0, 23.0, 2),
        (23.0, 28.0, 1),
        (28.0, 33.0, 0),
        (33.0, 37.0, 2),
        (37.0, 41.0, 3),
        (41.0, 46.0, 1),
    ];
    for (s, e, angle) in cuts {
        let item = multicam_item(&b.p, mc, sec(s), sec(e) - sec(s), angle, None, true);
        b.p.place_item(b.seq, v1, item, PlaceMode::Overwrite).expect("multicam video");
    }
    let audio = multicam_item(&b.p, mc, sec(0.0), sec(46.0), 0, Some(0), false);
    b.p.place_item(b.seq, a1, audio, PlaceMode::Overwrite).expect("multicam audio");
    for c in &t.claps {
        b.marker(sec(*c), "Clap", MarkerKind::Standard, Label::Orange);
    }
    b.marker(sec(20.4), "Horn", MarkerKind::Standard, Label::Orange);
    b.done()
}

fn multicam_item(p: &Project, mc: MulticamId, start: Time, dur: Time, angle: u32, audio_angle: Option<u32>, video: bool) -> Item {
    let id: ItemId = p.alloc();
    serde_json::from_value(json!({
        "id": id,
        "name": "Saturday Game",
        "start": start,
        "duration": dur,
        "kind": {"type": "multicam", "multicam": mc, "source_in": start, "angle": angle, "audio_angle": audio_angle},
        "effects": p.intrinsic_effects(video, !video),
    }))
    .expect("multicam item")
}

/// The talking head with captions from its transcript.
fn captions() -> Demo {
    let mut b = Builder::new("Demo Captions", 1080, 1920);
    let (v1, a1, a2) = (b.v(0), b.a(0), b.a(1));
    let th = b.m(id::TALKING_HEAD);
    let len = b.p.media(th).unwrap().info.duration.floor_frame(FPS);
    b.p.add_clip(b.seq, th, Some(TimeRange::at(Time::ZERO, len)), Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).expect("talking head");

    // Music under it, three passes of the 128 BPM track, the last cut at the end.
    let mlen = lib_asset(id::MUSIC_128_M4A).media_info.duration.floor_frame(FPS);
    let mut at = Time::ZERO;
    while at < len {
        let d = mlen.min(len - at);
        let m = b.clip(id::MUSIC_128_M4A, 0.0, d, at, None, Some(a2))[0];
        b.set(m, "razor.volume", "level", Value::Float(-20.0));
        at += d;
    }

    // Captions: break at sentence ends, pauses over 0.6 s, 6 words or 2.5 s.
    let tr = truth::talking_head_transcript();
    let mut cues: Vec<serde_json::Value> = Vec::new();
    let mut cur: Vec<&truth::TranscriptWord> = Vec::new();
    let words: Vec<&truth::TranscriptWord> = tr.words().collect();
    for (i, w) in words.iter().enumerate() {
        cur.push(w);
        let next_gap = words.get(i + 1).map(|n| n.start - w.end).unwrap_or(f64::MAX);
        let span = w.end - cur[0].start;
        let sentence_end = w.text.ends_with(['.', '?', '!']);
        if sentence_end || next_gap > 0.6 || cur.len() >= 6 || span > 2.5 {
            let text = cur.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
            let ws: Vec<serde_json::Value> = cur
                .iter()
                .map(|w| json!({"start": Time::from_secs(w.start), "end": Time::from_secs(w.end), "text": w.text}))
                .collect();
            cues.push(json!({
                "id": b.p.alloc::<CueId>(),
                "start": Time::from_secs(cur[0].start),
                "end": Time::from_secs(w.end),
                "text": text,
                "words": ws,
            }));
            cur.clear();
        }
    }
    let style = TextStyle { size: 78.0, weight: 800, stroke: Some((Rgba::BLACK, 6.0)), ..TextStyle::default() };
    let track: CaptionTrack = serde_json::from_value(json!({
        "id": b.p.alloc::<CaptionTrackId>(),
        "name": "English",
        "language": "en",
        "style": style,
        "look": "highlight",
        "highlight": Rgba::hex("#FFD60A"),
        "position": [0.5, 0.72],
        "cues": cues,
        "burn_in": true,
        "enabled": true,
    }))
    .expect("caption track");
    b.p.sequence_mut(b.seq).unwrap().captions.push(track);

    let st = truth::talking_head();
    for f in &st.fillers {
        b.marker(sec(f.start), &format!("Filler: {}", f.text.trim_end_matches([',', '.'])), MarkerKind::Todo, Label::Red);
    }
    for g in &st.silences_over_1s {
        b.marker(sec(g.start), &format!("Dead air {:.1} s", g.seconds), MarkerKind::Standard, Label::Gray);
    }
    b.done()
}

/// Three 1080p30 layers for the playback target: angle A full frame on V1, B and C half size in
/// the corners on V2 and V3, all showing the same event moment.
fn three_layers() -> Demo {
    let mut b = Builder::new("Demo Three Layers", 1920, 1080);
    let (v1, v2, a1) = (b.v(0), b.v(1), b.a(0));
    let v3 = b.add_video_track();
    let t = truth::multicam();
    let len = sec(30.0);
    let event = 5.0;
    let a = b.clip(id::CAM_A, event - t.angles[0].event_start, len, Time::ZERO, Some(v1), Some(a1));
    let bb = b.clip(id::CAM_B, event - t.angles[1].event_start, len, Time::ZERO, Some(v2), None)[0];
    let c = b.clip(id::CAM_C, event - t.angles[2].event_start, len, Time::ZERO, Some(v3), None)[0];
    for (item, pos) in [(bb, [0.75, 0.25]), (c, [0.25, 0.75])] {
        b.set(item, "razor.transform", "scale", Value::Float(50.0));
        b.set(item, "razor.transform", "position", Value::Vec2(pos));
    }
    let _ = a;
    b.done()
}

/// Tiny deterministic generator so the long timeline is the same every run.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % (hi - lo + 1) as u64) as i64
    }
}

/// Items in the long demo.
pub const LONG_ITEMS: usize = 3000;
/// Length of the long demo.
pub const LONG_SECONDS: i64 = 3600;

/// One hour, exactly 3000 items.
fn long() -> Demo {
    let mut b = Builder::new("Demo Long Hour", 1920, 1080);
    let (v1, v2, a1, a2) = (b.v(0), b.v(1), b.a(0), b.a(1));
    let v3 = b.add_video_track();
    let end = Time::from_secs(LONG_SECONDS as f64);
    let pool = [
        id::IPHONE_HEVC_4K_VERTICAL,
        id::IPHONE_H264_1080P60,
        id::PHONE_VFR,
        id::FILM_23976_TC,
        id::BROADCAST_2997_DF,
        id::PRORES_422,
        id::DNXHR_HQ,
        id::AV1_MKV,
        id::VP9_WEBM,
        id::TALKING_HEAD,
        id::GREEN_SCREEN,
        id::SHAKY,
        id::SCENE_CUTS,
        id::LONG_GOP,
        id::HDV_ANAMORPHIC,
        id::CAM_A,
        id::CAM_B,
        id::CAM_C,
        id::CAM_D,
        id::STILL_4K_PNG,
        id::STILL_VERTICAL_JPG,
    ];
    let mut rng = Lcg(0x5EED_CAFE);
    let mut at = Time::ZERO;
    let mut cuts = Vec::new();
    let mut n = 0usize;
    while at < end {
        let a = lib_asset(pool[rng.range(0, pool.len() as i64 - 1) as usize]);
        let mut frames = rng.range(60, 135);
        let media_len = if a.kind == MediaKind::Image { f64::MAX } else { a.duration };
        // Keep 0.5 s handles on both sides so dissolves have material.
        let max_frames = ((media_len - 1.0) * 30.0).floor() as i64;
        frames = frames.min(max_frames).max(30);
        let mut dur = Time::from_frames(frames, FPS);
        if at + dur > end {
            dur = end - at;
        }
        let room = if a.kind == MediaKind::Image { 0.0 } else { (media_len - 1.0 - dur.secs()).max(0.0) };
        let src_in = if a.kind == MediaKind::Image { 0.0 } else { 0.5 + room * (rng.range(0, 1000) as f64 / 1000.0) };
        b.clip(&a.id, src_in, dur, at, Some(v1), Some(a1));
        n += 1;
        at += dur;
        if at < end {
            cuts.push(at);
        }
    }
    // A2: music beds back to back.
    let beds = [id::MUSIC_120_WAV, id::MUSIC_128_M4A];
    let mut at = Time::ZERO;
    let mut k = 0;
    while at < end {
        let a = lib_asset(beds[k % 2]);
        let d = a.media_info.duration.floor_frame(FPS).min(end - at);
        b.clip(&a.id, 0.0, d, at, None, Some(a2));
        at += d;
        k += 1;
    }
    // V2: the alpha lower third for 4 s every 30 s.
    let mut overlays = 0;
    for s in (10..LONG_SECONDS).step_by(30) {
        b.clip(id::ALPHA_PRORES_4444, 0.0, sec(4.0), sec(s as f64), Some(v2), None);
        overlays += 1;
    }
    // V3: titles spread evenly to make exactly LONG_ITEMS.
    let used = b.p.sequence(b.seq).unwrap().items().count();
    let titles = LONG_ITEMS.checked_sub(used).unwrap_or_else(|| panic!("long demo overshot: {used} items before titles"));
    let spacing = end.0 / titles as i64;
    let tdur = Time(spacing).min(sec(2.5)).floor_frame(FPS);
    for i in 0..titles {
        let t = Time(spacing * i as i64).floor_frame(FPS);
        b.title(v3, &format!("Title {}", i + 1), t, tdur, [0.5, 0.15], 80.0, "fade");
    }
    // Dissolve on every 10th cut, a marker every 10 s, a chapter every 5 minutes.
    for c in cuts.iter().step_by(10) {
        b.transition(v1, *c, "razor.transition.cross_dissolve", sec(0.5), TransitionAlign::Center);
    }
    for s in (0..LONG_SECONDS).step_by(10) {
        let (kind, name) = if s % 300 == 0 { (MarkerKind::Chapter, format!("Minute {}", s / 60)) } else { (MarkerKind::Standard, format!("{s} s")) };
        b.marker(sec(s as f64), &name, kind, Label::Blue);
    }
    let _ = (n, overlays);
    b.done()
}
