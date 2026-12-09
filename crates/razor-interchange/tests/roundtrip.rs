//! Projects built in code, exported to each format, imported back, compared clip by clip
//! (timing exact to the flick, so exact to the frame).

use razor_core::ops::PlaceMode;
use razor_core::*;
use razor_interchange::*;

fn add_media(p: &mut Project, path: &str, secs: f64, rate: Rate, video: bool, audio: bool) -> MediaId {
    let id: MediaId = p.alloc();
    p.media.push(MediaItem {
        id,
        path: path.into(),
        name: fileurl::file_name(path).into(),
        bin: None,
        info: MediaInfo {
            kind: if video { MediaKind::Video } else { MediaKind::Audio },
            duration: Time::from_secs(secs),
            video: video.then(|| VideoInfo { width: 1920, height: 1080, rate, stream_index: 0, ..Default::default() }),
            audio: if audio { vec![AudioInfo { stream_index: if video { 1 } else { 0 }, sample_rate: 48000, channels: 2, codec: "aac".into() }] } else { vec![] },
            container: "mov".into(),
            creation_time: None,
            timecode: None,
            file_size: 0,
        },
        proxy: None,
        label: Label::None,
        rating: Rating::None,
        notes: String::new(),
        analysis: Default::default(),
        offline: false,
        markers: vec![],
        audio_role: None,
    });
    id
}

struct Fx {
    p: Project,
    seq: SequenceId,
    rate: Rate,
    v: Vec<TrackId>,
    a: Vec<TrackId>,
    m: Vec<MediaId>,
}

impl Fx {
    fn new(rate: Rate, w: u32, h: u32) -> Fx {
        let mut p = Project::new("Interchange Test");
        let settings = SequenceSettings { width: w, height: h, rate, ..SequenceSettings::default() };
        let seq = p.add_sequence("Cut 1", settings);
        let s = p.sequence(seq).unwrap();
        let (v, a) = (s.video_tracks.iter().map(|t| t.id).collect(), s.audio_tracks.iter().map(|t| t.id).collect());
        let mut fx = Fx { p, seq, rate, v, a, m: vec![] };
        fx.m.push(add_media(&mut fx.p, r"C:\Test Media\Capital Building 1.mov", 60.0, rate, true, true));
        fx.m.push(add_media(&mut fx.p, r"C:\Test Media\Capital Building 2.mov", 60.0, rate, true, true));
        fx.m.push(add_media(&mut fx.p, r"D:\B Roll\Rink (wide) #3.mp4", 60.0, rate, true, true));
        fx.m.push(add_media(&mut fx.p, r"F:\Music\Bangers\Track 01.wav", 120.0, rate, false, true));
        fx
    }
    fn f(&self, n: i64) -> Time {
        Time::from_frames(n, self.rate)
    }
    /// Clip of `len` frames from source frame `src`, at frame `at`, on V(vt)/A(at_).
    fn clip(&mut self, m: usize, src: i64, len: i64, at: i64, vt: Option<usize>, atk: Option<usize>) -> Vec<ItemId> {
        let r = TimeRange::at(self.f(src), self.f(len));
        let (seq, media, start) = (self.seq, self.m[m], self.f(at));
        let vt = vt.map(|i| self.v[i]);
        let atk = atk.map(|i| self.a[i]);
        self.p.add_clip(seq, media, Some(r), start, vt, atk, PlaceMode::Overwrite).unwrap()
    }
    fn effect_id(&self, item: ItemId, kind: &str) -> EffectId {
        self.p.sequence(self.seq).unwrap().item(item).unwrap().effect(kind).unwrap().id
    }
    fn set(&mut self, item: ItemId, kind: &str, name: &str, v: Value) {
        let e = self.effect_id(item, kind);
        self.p.set_param(self.seq, item, e, name, v, None).unwrap();
    }
    fn timeline(&self) -> Timeline {
        Timeline::from_sequence(&self.p, self.seq).unwrap().0
    }
}

fn title(text: &str) -> Title {
    Title {
        text: text.into(),
        style: TextStyle::default(),
        position: [0.5, 0.75],
        max_width: 1.0,
        anim_in: TextAnim::None,
        anim_out: TextAnim::None,
        anim_duration: Time::from_millis(400),
    }
}

fn place_title(fx: &mut Fx, track: usize, at: i64, len: i64, text: &str) -> ItemId {
    let id: ItemId = fx.p.alloc();
    let item = Item {
        id,
        name: text.into(),
        start: fx.f(at),
        duration: fx.f(len),
        kind: ItemKind::Title(title(text)),
        effects: fx.p.intrinsic_effects(true, false),
        enabled: true,
        link: None,
        group: None,
        label: Label::None,
        markers: vec![],
    };
    let (seq, t) = (fx.seq, fx.v[track]);
    fx.p.place_item(seq, t, item, PlaceMode::Overwrite).unwrap()
}

fn import(text: &str, f: Format, rate: Rate) -> (Project, ImportReport) {
    let mut q = Project::new("Imported");
    let opts = ImportOptions { rate: (f == Format::Edl).then_some(rate), size: (f == Format::Edl).then_some((1920, 1080)), ..Default::default() };
    let rep = import_timeline(text, f, &mut q, &opts).unwrap_or_else(|e| panic!("{f:?} import failed: {e}\n{text}"));
    (q, rep)
}

fn assert_same(a: &Timeline, b: &Timeline, f: Format, text: &str) {
    let (sa, sb) = (model::summary(a), model::summary(b));
    if sa != sb {
        let mut msg = format!("{f:?} round trip changed the timeline\n--- before\n");
        for l in &sa {
            msg.push_str(&format!("{}{l}\n", if sb.contains(l) { "  " } else { "- " }));
        }
        msg.push_str("--- after\n");
        for l in &sb {
            msg.push_str(&format!("{}{l}\n", if sa.contains(l) { "  " } else { "+ " }));
        }
        msg.push_str("--- document\n");
        msg.push_str(text);
        panic!("{msg}");
    }
}

/// Cuts, gaps, a centered dissolve, a fade in and a fade out, linked audio on A1, music on A2,
/// a 2x clip and a reversed clip. Every format can carry this.
fn cut_project(rate: Rate) -> Fx {
    let mut fx = Fx::new(rate, 1920, 1080);
    let fps = rate.nominal_fps() as i64;
    // Clip 1: 4 s from 2 s in, at 0, video + audio.
    fx.clip(0, 2 * fps, 4 * fps, 0, Some(0), Some(0));
    // Clip 2: 3 s at 4 s, dissolve on the cut (20 frames, centered) on video and audio.
    fx.clip(1, 10 * fps, 3 * fps, 4 * fps, Some(0), Some(0));
    let (seq, v1, a1) = (fx.seq, fx.v[0], fx.a[0]);
    fx.p.add_transition(seq, v1, fx.f(4 * fps), "razor.transition.cross_dissolve", fx.f(20), TransitionAlign::Center).unwrap();
    fx.p.add_transition(seq, a1, fx.f(4 * fps), "razor.transition.audio_crossfade", fx.f(20), TransitionAlign::Center).unwrap();
    // Gap 7 s..8 s, then clip 3 at 2x: 2 s of source in 1 s.
    let ids = fx.clip(2, 5 * fps, 2 * fps, 8 * fps, Some(0), Some(0));
    for id in &ids {
        fx.p.set_speed(seq, *id, 2.0, false, false).unwrap();
    }
    // Clip 4 reversed, 1 s at 9 s, with a fade to black over its last 15 frames.
    let ids = fx.clip(0, 30 * fps, fps, 9 * fps, Some(0), Some(0));
    for id in &ids {
        fx.p.set_speed(seq, *id, 1.0, true, false).unwrap();
    }
    fx.p.add_transition(seq, v1, fx.f(10 * fps), "razor.transition.cross_dissolve", fx.f(15), TransitionAlign::EndAtCut).unwrap();
    // Fade in from black at the head of clip 1.
    fx.p.add_transition(seq, v1, Time::ZERO, "razor.transition.cross_dissolve", fx.f(10), TransitionAlign::StartAtCut).unwrap();
    // Music on A2 for the whole thing.
    fx.clip(3, 0, 11 * fps, 0, None, Some(1));
    fx
}

const RATES: [Rate; 3] = [Rate::FPS_29_97, Rate::FPS_23_976, Rate::FPS_30];

#[test]
fn edl_round_trip() {
    for rate in RATES {
        let mut fx = cut_project(rate);
        let fps = rate.nominal_fps() as i64;
        let seq = fx.seq;
        // Locators: one over V1, one in the V1 gap (lands on the music event).
        fx.p.add_marker(seq, fx.f(fps + 3), "Intro", MarkerKind::Standard, Label::Red).unwrap();
        fx.p.add_marker(seq, fx.f(7 * fps + 15), "Gap Note", MarkerKind::Standard, Label::Green).unwrap();
        let out = edl::export(&fx.p, fx.seq, &edl::EdlOptions::default()).unwrap();
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        if rate == Rate::FPS_29_97 {
            assert!(out.text.contains("FCM: DROP FRAME"));
            assert!(out.text.contains("01:00:00;00"), "{}", out.text);
        }
        assert!(out.text.contains("M2   "), "{}", out.text);
        let (q, rep) = import(&out.text, Format::Edl, rate);
        assert_eq!(rep.missing.len(), 4, "{:?}", rep.missing);
        let got = Timeline::from_sequence(&q, rep.sequences[0]).unwrap().0;
        assert_same(&fx.timeline(), &got, Format::Edl, &out.text);
    }
}

#[test]
fn otio_round_trip_is_exact() {
    for rate in RATES {
        let mut fx = cut_project(rate);
        let fps = rate.nominal_fps() as i64;
        let seq = fx.seq;
        // Extras only OTIO (with Razor metadata) carries exactly.
        let t = place_title(&mut fx, 1, fps, 2 * fps, "Hello & <goodbye>");
        fx.set(t, "razor.opacity", "opacity", Value::Float(50.0));
        let ids = fx.clip(2, 0, 2 * fps, 5 * fps, Some(1), None);
        fx.set(ids[0], "razor.transform", "position", Value::Vec2([0.25, 0.75]));
        fx.set(ids[0], "razor.transform", "scale", Value::Float(150.0));
        fx.p.update_item(seq, ids[0], |it| {
            it.markers.push(Marker { id: MarkerId(999_998), time: Time::from_frames(3, rate), duration: Time::ZERO, name: "punch".into(), note: "zoom here".into(), color: Label::Yellow, kind: MarkerKind::Standard });
            it.enabled = false;
        })
        .unwrap();
        // A speed ramp.
        let r = fx.clip(1, 0, 2 * fps, 12 * fps, Some(0), None)[0];
        fx.p.update_item(seq, r, |it| {
            if let ItemKind::Media { speed, .. } = &mut it.kind {
                speed.remap = vec![
                    RemapKey { t: Time::ZERO, source: Time::ZERO, interp: Interp::Linear },
                    RemapKey { t: Time::from_frames(fps, rate), source: Time::from_frames(2 * fps, rate), interp: Interp::EaseOut },
                    RemapKey { t: Time::from_frames(2 * fps, rate), source: Time::from_frames(3 * fps, rate), interp: Interp::Linear },
                ];
            }
        })
        .unwrap();
        fx.p.add_marker(seq, fx.f(fps), "Intro", MarkerKind::Standard, Label::Red).unwrap();
        fx.p.add_marker(seq, fx.f(5 * fps), "Part 2", MarkerKind::Chapter, Label::None).unwrap();
        fx.p.add_marker(seq, fx.f(8 * fps), "fix color", MarkerKind::Todo, Label::Blue).unwrap();
        let out = otio::export(&fx.p, fx.seq).unwrap();
        let (q, rep) = import(&out.text, Format::Otio, rate);
        let got = Timeline::from_sequence(&q, rep.sequences[0]).unwrap().0;
        assert_same(&fx.timeline(), &got, Format::Otio, &out.text);
        // Titles keep their whole style through Razor metadata.
        let s = q.sequence(rep.sequences[0]).unwrap();
        let it = s.items().find(|i| matches!(i.kind, ItemKind::Title(_))).unwrap();
        assert_eq!(it.kind, ItemKind::Title(title("Hello & <goodbye>")));
        // Plain OTIO readers see a 29.97 rate and frame counts.
        let j: serde_json::Value = serde_json::from_str(&out.text).unwrap();
        let first = &j["tracks"]["children"][0]["children"][0];
        assert!(first["OTIO_SCHEMA"] == "Transition.1" || first["OTIO_SCHEMA"] == "Clip.2", "{first}");
        let dur = &j["tracks"]["children"][0]["children"][1]["source_range"]["duration"];
        assert_eq!(dur["value"].as_f64().unwrap(), (4 * fps) as f64);
        assert!((dur["rate"].as_f64().unwrap() - rate.fps()).abs() < 1e-9);
    }
}

/// What FCPXML carries: V1 storyline with dissolves, connected video, titles and audio,
/// markers, speed, opacity, position, scale, volume.
fn fcpxml_project(rate: Rate) -> Fx {
    let mut fx = cut_project(rate);
    let fps = rate.nominal_fps() as i64;
    let seq = fx.seq;
    // The A1 crossfade under the V1 dissolve rides in the dissolve (filter-audio).
    let t = place_title(&mut fx, 1, fps, 2 * fps, "Hello & <goodbye>");
    fx.set(t, "razor.opacity", "opacity", Value::Float(50.0));
    let ids = fx.clip(2, 0, 2 * fps, 5 * fps, Some(1), None);
    fx.set(ids[0], "razor.transform", "position", Value::Vec2([0.25, 0.75]));
    fx.set(ids[0], "razor.transform", "scale", Value::Float(150.0));
    fx.p.update_item(seq, ids[0], |it| {
        it.markers.push(Marker { id: MarkerId(999_999), time: Time::from_frames(3, rate), duration: Time::ZERO, name: "punch".into(), note: "zoom here".into(), color: Label::None, kind: MarkerKind::Standard });
        it.enabled = false;
    })
    .unwrap();
    // Music at -6 dB.
    let music = fx.p.sequence(seq).unwrap().audio_tracks[1].items[0].id;
    fx.set(music, "razor.volume", "level", Value::Float(-6.0));
    fx.p.add_marker(seq, fx.f(fps), "Intro", MarkerKind::Standard, Label::None).unwrap();
    fx.p.add_marker(seq, fx.f(5 * fps), "Part 2", MarkerKind::Chapter, Label::None).unwrap();
    fx.p.add_marker(seq, fx.f(8 * fps), "fix color", MarkerKind::Todo, Label::None).unwrap();
    fx
}

#[test]
fn fcpxml_round_trip() {
    for rate in RATES {
        let fx = fcpxml_project(rate);
        let out = fcpxml::export(&fx.p, fx.seq, &fcpxml::FcpxmlOptions::default()).unwrap();
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        let doc = xml::parse(&out.text).expect("well-formed");
        assert_eq!(doc.attr("version"), Some("1.10"));
        assert!(out.text.contains("file:///C:/Test%20Media/Capital%20Building%201.mov"), "{}", out.text);
        assert!(out.text.contains("file:///D:/B%20Roll/Rink%20%28wide%29%20%233.mp4"));
        let (q, rep) = import(&out.text, Format::Fcpxml, rate);
        let got = Timeline::from_sequence(&q, rep.sequences[0]).unwrap().0;
        assert_same(&fx.timeline(), &got, Format::Fcpxml, &out.text);
        // The title comes back with its text and position.
        let s = q.sequence(rep.sequences[0]).unwrap();
        let ItemKind::Title(t) = &s.items().find(|i| matches!(i.kind, ItemKind::Title(_))).unwrap().kind else { unreachable!() };
        assert_eq!(t.text, "Hello & <goodbye>");
        assert!((t.position[1] - 0.75).abs() < 1e-9 && (t.position[0] - 0.5).abs() < 1e-9, "{:?}", t.position);
        assert!((t.style.size - 96.0).abs() < 1e-6);
    }
}

#[test]
fn xmeml_round_trip() {
    for rate in RATES {
        let mut fx = cut_project(rate);
        let fps = rate.nominal_fps() as i64;
        let seq = fx.seq;
        let ids = fx.clip(2, 0, 2 * fps, 5 * fps, Some(1), None);
        fx.set(ids[0], "razor.opacity", "opacity", Value::Float(50.0));
        let music = fx.p.sequence(seq).unwrap().audio_tracks[1].items[0].id;
        fx.set(music, "razor.volume", "level", Value::Float(-6.0));
        fx.p.add_marker(seq, fx.f(fps), "Intro", MarkerKind::Standard, Label::None).unwrap();
        let out = xmeml::export(&fx.p, fx.seq, &xmeml::XmemlOptions::default()).unwrap();
        let doc = xml::parse(&out.text).expect("well-formed");
        assert_eq!(doc.name, "xmeml");
        assert!(out.text.contains("file://localhost/C:/Test%20Media/Capital%20Building%201.mov"));
        let (q, rep) = import(&out.text, Format::Xmeml, rate);
        let got = Timeline::from_sequence(&q, rep.sequences[0]).unwrap().0;
        assert_same(&fx.timeline(), &got, Format::Xmeml, &out.text);
    }
}

#[test]
fn import_into_same_project_reuses_media_and_reports_missing() {
    let mut fx = cut_project(Rate::FPS_30);
    let out = fcpxml::export(&fx.p, fx.seq, &fcpxml::FcpxmlOptions::default()).unwrap();
    let before = fx.p.media.len();
    let rep = import_timeline(&out.text, Format::Fcpxml, &mut fx.p, &ImportOptions::default()).unwrap();
    assert_eq!(fx.p.media.len(), before);
    assert_eq!(rep.media_reused.len(), 4);
    assert!(rep.missing.is_empty());
    assert_eq!(fx.p.sequence(rep.sequences[0]).unwrap().name, "Cut 1 2");

    // A fresh project: everything missing, offline, unprobed.
    let mut q = Project::new("x");
    let rep = import_timeline(&out.text, Format::Fcpxml, &mut q, &ImportOptions::default()).unwrap();
    assert_eq!(rep.missing.len(), 4);
    assert_eq!(rep.unprobed.len(), 4);
    assert!(q.media.iter().all(|m| m.offline));
    let m = q.media.iter().find(|m| m.path.ends_with("Track 01.wav")).unwrap();
    assert_eq!(m.info.kind, MediaKind::Audio);
    assert_eq!(m.info.duration, Time::from_secs(120.0));
}

#[test]
fn probe_fills_media_info() {
    let dir = std::env::temp_dir().join("razor-interchange-probe");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Real Clip.mov");
    std::fs::write(&file, b"not really a movie").unwrap();
    let mut fx = Fx::new(Rate::FPS_30, 1920, 1080);
    let m = add_media(&mut fx.p, file.to_str().unwrap(), 10.0, Rate::FPS_30, true, true);
    fx.m.push(m);
    fx.clip(4, 0, 30, 0, Some(0), Some(0));
    let out = otio::export(&fx.p, fx.seq).unwrap();
    let probe = |path: &str| -> Option<MediaInfo> {
        assert!(path.ends_with("Real Clip.mov"));
        Some(MediaInfo { kind: MediaKind::Video, duration: Time::from_secs(42.0), video: None, audio: vec![], container: "probed".into(), creation_time: None, timecode: None, file_size: 1 })
    };
    let mut q = Project::new("x");
    let rep = import_timeline(&out.text, Format::Otio, &mut q, &ImportOptions { probe: Some(&probe), ..Default::default() }).unwrap();
    assert!(rep.missing.is_empty());
    assert!(rep.unprobed.is_empty());
    assert_eq!(q.media[0].info.container, "probed");
    assert!(!q.media[0].offline);
}

#[test]
fn edl_from_other_apps() {
    // Premiere / Resolve style: AX reels with clip name comments, a dissolve, a speed change,
    // audio on channel 3 through an AUD note, and a stray line.
    let edl = "TITLE: Promo v3\r\nFCM: NON-DROP FRAME\r\n\r\n001  AX       V     C        00:00:10:00 00:00:13:15 01:00:00:00 01:00:03:15\r\n* FROM CLIP NAME: IMG_1234.MOV\r\n\r\n002  AX       V     C        00:00:13:15 00:00:13:15 01:00:03:15 01:00:03:15\r\n002  AX       V     D    030 00:01:00:00 00:01:05:00 01:00:03:15 01:00:08:15\r\n* FROM CLIP NAME: IMG_1234.MOV\r\n* TO CLIP NAME: IMG_1240.MOV\r\n\r\n003  AX       V     C        00:00:20:00 00:00:22:00 01:00:08:15 01:00:09:15\r\nM2   AX       060.0                00:00:20:00\r\n* FROM CLIP NAME: IMG_1250.MOV\r\n\r\n004  AX       NONE  C        00:00:00:00 00:00:09:15 01:00:00:00 01:00:09:15\r\nAUD   3\r\n* FROM CLIP NAME: Song.wav\r\nSWM  garbage line\r\n";
    let mut q = Project::new("x");
    let rep = import_timeline(edl, Format::Edl, &mut q, &ImportOptions { rate: Some(Rate::FPS_30), size: Some((1920, 1080)), ..Default::default() }).unwrap();
    let s = q.sequence(rep.sequences[0]).unwrap();
    assert_eq!(s.name, "Promo v3");
    let f = |n: i64| Time::from_frames(n, Rate::FPS_30);
    let v: Vec<(Time, Time, Option<Time>)> = s.video_tracks[0].items.iter().map(|i| (i.start, i.duration, i.source_in())).collect();
    // 30-frame dissolve starting at 3:15 is even, so the cut sits in its middle (4:00).
    assert_eq!(v, vec![(f(0), f(120), Some(f(300))), (f(120), f(135), Some(f(1815))), (f(255), f(30), Some(f(600)))]);
    let x = &s.video_tracks[0].transitions[0];
    assert_eq!((x.at, x.duration, x.align), (f(120), f(30), TransitionAlign::Center));
    assert_eq!(s.video_tracks[0].items[2].speed().unwrap().rate, 2.0);
    assert_eq!(s.audio_tracks.len(), 3);
    assert_eq!(s.audio_tracks[2].items.len(), 1);
    assert_eq!(rep.missing.len(), 4);
    assert!(rep.warnings.iter().any(|w| w.contains("weren't understood")), "{:?}", rep.warnings);
}

#[test]
fn edl_reel_names() {
    let fx = cut_project(Rate::FPS_25);
    let out = edl::export(&fx.p, fx.seq, &edl::EdlOptions::default()).unwrap();
    // "Capital Building 1" and "... 2" must not share a reel.
    let reels: std::collections::BTreeSet<&str> = out.text.lines().filter(|l| l.starts_with(char::is_numeric)).map(|l| l.split_whitespace().nth(1).unwrap()).collect();
    assert!(reels.iter().all(|r| r.len() <= 8), "{reels:?}");
    assert!(reels.contains("CAPITALB") && reels.contains("UILDING2"), "{reels:?}");
    let ax = edl::export(&fx.p, fx.seq, &edl::EdlOptions { reels: edl::ReelNames::Ax, ..Default::default() }).unwrap();
    let (q, rep) = import(&ax.text, Format::Edl, Rate::FPS_25);
    let got = Timeline::from_sequence(&q, rep.sequences[0]).unwrap().0;
    assert_same(&fx.timeline(), &got, Format::Edl, &ax.text);
}

#[test]
fn fcpxml_apple_sample() {
    // Apple's own example from "Describing Final Cut Pro Items in FCPXML" (FCPXML 1.10).
    let doc = r#"<fcpxml version="1.10">
    <import-options>
        <option key="library location" value="file:///Volumes/FCPXLibraries/MyLibrary.fcpbundle"/>
    </import-options>
    <resources>
        <format id="r1" name="FFVideoFormat1080p30"/>
        <asset id="r2" start="0s" duration="10s" hasVideo="1" hasAudio="1" format="r1" audioSources="1" audioChannels="2" audioRate="48000">
            <media-rep kind="original-media" src="file:///Volumes/Media/MyMovie1.mov"/>
        </asset>
        <asset id="r3" start="0s" duration="20s" hasVideo="1" hasAudio="1" format="r1" audioSources="1" audioChannels="2" audioRate="48000">
            <media-rep kind="original-media" src="file:///Volumes/Media/MyMovie2.mov"/>
        </asset>
        <asset id="r4" start="10s" duration="40s" hasVideo="1" hasAudio="1" format="r1" audioSources="1" audioChannels="2" audioRate="48000">
            <media-rep kind="original-media"  src="file:///Volumes/Media/MyMovie3.mov"/>
        </asset>
    </resources>
    <project name="MyProjectWithMarkers">
        <sequence format="r1">
            <spine>
                <asset-clip name="MyMovie1" ref="r2" start="0s" duration="5s" audioRole="dialogue">
                    <marker start="2s" duration="1000/30000s" value="My Marker 1"/>
                </asset-clip>
                <asset-clip name="MyMovie3" ref="r4" offset="5s" start="15s" duration="5s" audioRole="dialogue">
                    <chapter-marker start="18s" duration="1000/30000s" value="Chapter 2" posterOffset="19s"/>
                </asset-clip>
                <asset-clip name="MyMovie1" ref="r2" offset="10s" start="5s" duration="5s" audioRole="dialogue">
                    <marker start="8s" duration="1000/30000s" value="My Marker 2"/>
                </asset-clip>
                <asset-clip name="MyMovie2" ref="r3" offset="15s" start="5s" duration="5s" audioRole="dialogue">
                    <marker start="6s" duration="1000/30000s" value="My To Do 1" completed="0"/>
                    <marker start="8s" duration="1000/30000s" value="My To Do 2" completed="1"/>
                </asset-clip>
                <asset-clip name="MyMovie1" ref="r2" offset="20s" start="0s" duration="5s" audioRole="dialogue">
                    <marker start="4s" duration="1000/30000s" value="My Marker 3"/>
                </asset-clip>
            </spine>
        </sequence>
    </project>
    <asset-clip name="MyMovie1" ref="r2" format="r1" start="0s" duration="10s" audioRole="dialogue"/>
</fcpxml>"#;
    let mut q = Project::new("x");
    let rep = import_timeline(doc, Format::Fcpxml, &mut q, &ImportOptions::default()).unwrap();
    let s = q.sequence(rep.sequences[0]).unwrap();
    assert_eq!(s.name, "MyProjectWithMarkers");
    assert_eq!((s.settings.width, s.settings.height, s.settings.rate), (1920, 1080, Rate::FPS_30));
    let sec = Time::from_secs;
    let v: Vec<(Time, Option<Time>)> = s.video_tracks[0].items.iter().map(|i| (i.start, i.source_in())).collect();
    assert_eq!(v, vec![(sec(0.0), Some(sec(0.0))), (sec(5.0), Some(sec(5.0))), (sec(10.0), Some(sec(5.0))), (sec(15.0), Some(sec(5.0))), (sec(20.0), Some(sec(0.0)))]);
    assert_eq!(s.audio_tracks[0].items.len(), 5);
    assert!(s.video_tracks[0].items.iter().zip(&s.audio_tracks[0].items).all(|(a, b)| a.link.is_some() && a.link == b.link));
    let m: Vec<(Time, &str, MarkerKind)> = s.markers.iter().map(|m| (m.time, m.name.as_str(), m.kind)).collect();
    assert_eq!(
        m,
        vec![
            (sec(2.0), "My Marker 1", MarkerKind::Standard),
            (sec(8.0), "Chapter 2", MarkerKind::Chapter),
            (sec(13.0), "My Marker 2", MarkerKind::Standard),
            (sec(16.0), "My To Do 1", MarkerKind::Todo),
            (sec(18.0), "My To Do 2", MarkerKind::Todo),
            (sec(24.0), "My Marker 3", MarkerKind::Standard),
        ]
    );
    let m3 = q.media.iter().find(|m| m.path.ends_with("MyMovie3.mov")).unwrap();
    assert_eq!(m3.path, "/Volumes/Media/MyMovie3.mov");
    assert_eq!(m3.info.duration, sec(40.0));
    assert_eq!(rep.missing.len(), 3);
}

/// The structures Final Cut Pro itself writes: `clip` with `video` and its audio anchored
/// below, a J cut through `audioStart`, a compound clip, a connected storyline with a dissolve,
/// a synchronized clip, a gap with a marker, an audition, and a 01:00:00:00 sequence start.
#[test]
fn fcpxml_final_cut_structures() {
    let rate = Rate::FPS_23_976;
    let f = |n: i64| Time::from_frames(n, rate);
    let r = |n: i64| format!("{}/24000s", n * 1001);
    let h = |n: i64| format!("{}/24000s", (86400 + n) * 1001); // 01:00:00:00 plus n frames
    let doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE fcpxml>
<fcpxml version="1.11">
  <resources>
    <format id="r1" name="FFVideoFormat1080p2398" frameDuration="1001/24000s" width="1920" height="1080" colorSpace="1-1-1 (Rec. 709)"/>
    <asset id="r2" name="Interview" uid="A1" start="{h0}" duration="{r600}" hasVideo="1" format="r1" hasAudio="1" videoSources="1" audioSources="1" audioChannels="2" audioRate="48000">
      <media-rep kind="original-media" sig="X" src="file:///Users/me/Movies/Interview.mov"/>
    </asset>
    <asset id="r3" name="Broll" uid="B1" start="0s" duration="{r240}" hasVideo="1" format="r1" hasAudio="0" videoSources="1">
      <media-rep kind="original-media" src="file:///Users/me/Movies/Broll.mov"/>
    </asset>
    <media id="r4" name="Compound Clip 1">
      <sequence format="r1" duration="{r48}" tcStart="0s" tcFormat="NDF" audioLayout="stereo" audioRate="48k">
        <spine>
          <asset-clip ref="r3" offset="0s" name="Broll" start="{r24}" duration="{r48}" tcFormat="NDF"/>
        </spine>
      </sequence>
    </media>
    <effect id="r5" name="Cross Dissolve" uid="FxPlug:4731E73A-8DAC-4113-9A30-AE85B1761265"/>
  </resources>
  <library location="file:///Users/me/Movies/Test.fcpbundle/">
    <event name="Test">
      <project name="FCP Style" uid="P1" modDate="2026-12-08 10:00:00 -0700">
        <sequence format="r1" duration="{r312}" tcStart="{h0}" tcFormat="NDF" audioLayout="stereo" audioRate="48k">
          <spine>
            <clip name="Interview" offset="{h0}" start="{h48}" duration="{r96}" format="r1" tcFormat="NDF">
              <video ref="r2" offset="{h0}" start="{h0}" duration="{r600}">
                <audio lane="-1" ref="r2" offset="{h0}" start="{h0}" duration="{r600}" role="dialogue"/>
              </video>
              <spine lane="1" offset="{h72}">
                <asset-clip ref="r3" offset="0s" name="B1" start="0s" duration="{r24}"/>
                <transition name="Cross Dissolve" offset="{r20}" duration="{r8}">
                  <filter-video ref="r5" name="Cross Dissolve"/>
                </transition>
                <asset-clip ref="r3" offset="{r24}" name="B2" start="{r120}" duration="{r24}"/>
              </spine>
            </clip>
            <asset-clip ref="r2" offset="{h96}" name="Interview J" start="{h200}" duration="{r72}" audioStart="{h188}" audioDuration="{r84}" tcFormat="NDF" audioRole="dialogue"/>
            <ref-clip ref="r4" offset="{h168}" name="Compound Clip 1" duration="{r48}"/>
            <sync-clip offset="{h216}" name="Synced" start="{h0}" duration="{r48}" tcFormat="NDF">
              <spine>
                <asset-clip ref="r3" offset="{h0}" name="Broll" start="{r48}" duration="{r48}"/>
              </spine>
            </sync-clip>
            <gap name="Gap" offset="{h264}" start="{h0}" duration="{r24}">
              <marker start="{h12}" duration="1001/24000s" value="Gap marker" note="check"/>
            </gap>
            <audition offset="{h288}">
              <asset-clip ref="r3" offset="{h288}" name="Pick" start="0s" duration="{r24}"/>
              <asset-clip ref="r3" offset="{h288}" name="Alt" start="{r100}" duration="{r24}"/>
            </audition>
          </spine>
        </sequence>
      </project>
    </event>
  </library>
</fcpxml>"#,
        h0 = h(0),
        h12 = h(12),
        h48 = h(48),
        h72 = h(72),
        h96 = h(96),
        h168 = h(168),
        h188 = h(188),
        h200 = h(200),
        h216 = h(216),
        h264 = h(264),
        h288 = h(288),
        r8 = r(8),
        r20 = r(20),
        r24 = r(24),
        r48 = r(48),
        r72 = r(72),
        r84 = r(84),
        r96 = r(96),
        r100 = r(100),
        r120 = r(120),
        r240 = r(240),
        r312 = r(312),
        r600 = r(600),
    );
    let mut q = Project::new("x");
    let rep = import_timeline(&doc, Format::Fcpxml, &mut q, &ImportOptions::default()).unwrap();
    let s = q.sequence(rep.sequences[0]).unwrap();
    assert_eq!(s.settings.rate, rate);
    let items = |t: &Track| -> Vec<(Time, Time, Option<Time>, String)> { t.items.iter().map(|i| (i.start, i.duration, i.source_in(), i.name.clone())).collect() };
    assert_eq!(
        items(&s.video_tracks[0]),
        vec![
            (f(0), f(96), Some(f(48)), "Interview".into()),
            (f(96), f(72), Some(f(200)), "Interview J".into()),
            (f(168), f(48), Some(f(0)), "Compound Clip 1".into()),
            (f(216), f(48), Some(f(48)), "Broll".into()),
            (f(288), f(24), Some(f(0)), "Pick".into()),
        ]
    );
    assert_eq!(items(&s.video_tracks[1]), vec![(f(24), f(24), Some(f(0)), "B1".into()), (f(48), f(24), Some(f(120)), "B2".into())]);
    let x = &s.video_tracks[1].transitions[0];
    assert_eq!((x.at, x.duration, x.align), (f(48), f(8), TransitionAlign::Center));
    // Interview audio on A1; the J cut's audio starts 12 frames early, under the first clip's
    // audio, so it moves down to A2 and stays linked to its picture.
    assert_eq!(items(&s.audio_tracks[0]), vec![(f(0), f(96), Some(f(48)), "Interview".into())]);
    assert_eq!(items(&s.audio_tracks[1]), vec![(f(84), f(84), Some(f(188)), "Interview J".into())]);
    assert_eq!(s.audio_tracks[1].items[0].link, s.video_tracks[0].items[1].link);
    assert!(s.video_tracks[0].items[0].link.is_some());
    assert_eq!(s.video_tracks[0].items[0].link, s.audio_tracks[0].items[0].link);
    let m: Vec<(Time, &str, &str)> = s.markers.iter().map(|m| (m.time, m.name.as_str(), m.note.as_str())).collect();
    assert_eq!(m, vec![(f(276), "Gap marker", "check")]);
    let iv = q.media.iter().find(|m| m.path.ends_with("Interview.mov")).unwrap();
    assert_eq!(iv.path, "/Users/me/Movies/Interview.mov");
    assert_eq!(iv.info.timecode.as_deref(), Some("01:00:00:00"));
    // The compound clip is a nested sequence of its own.
    assert!(matches!(s.video_tracks[0].items[2].kind, ItemKind::Nested { .. }));
    assert_eq!(rep.nested.len(), 1);
    let c = q.sequence(rep.nested[0]).unwrap();
    assert_eq!(c.name, "Compound Clip 1");
    assert_eq!(items(&c.video_tracks[0]), vec![(f(0), f(48), Some(f(24)), "Broll".into())]);
}

/// FCP7 / Premiere layout: a clip next to a transition has -1 for that start or end, and its
/// in/out run through the transition.
#[test]
fn xmeml_premiere_style() {
    let doc = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE xmeml>
<xmeml version="4">
  <sequence id="sequence-2">
    <name>Premiere Cut</name>
    <duration>200</duration>
    <rate><timebase>24</timebase><ntsc>TRUE</ntsc></rate>
    <media>
      <video>
        <format><samplecharacteristics><width>1920</width><height>1080</height></samplecharacteristics></format>
        <track>
          <clipitem id="clipitem-1">
            <name>A.mov</name>
            <duration>500</duration>
            <rate><timebase>24</timebase><ntsc>TRUE</ntsc></rate>
            <start>0</start>
            <end>-1</end>
            <in>10</in>
            <out>120</out>
            <file id="file-1">
              <name>A.mov</name>
              <pathurl>file://localhost/C%3a/Footage/A.mov</pathurl>
              <rate><timebase>24</timebase><ntsc>TRUE</ntsc></rate>
              <duration>500</duration>
              <media><video/><audio><channelcount>2</channelcount></audio></media>
            </file>
            <link><linkclipref>clipitem-1</linkclipref><mediatype>video</mediatype><trackindex>1</trackindex><clipindex>1</clipindex></link>
            <link><linkclipref>clipitem-3</linkclipref><mediatype>audio</mediatype><trackindex>1</trackindex><clipindex>1</clipindex><groupindex>1</groupindex></link>
          </clipitem>
          <transitionitem>
            <start>90</start>
            <end>110</end>
            <alignment>center</alignment>
            <effect><name>Cross Dissolve</name><effectid>Cross Dissolve</effectid><effecttype>transition</effecttype><mediatype>video</mediatype></effect>
          </transitionitem>
          <clipitem id="clipitem-2">
            <name>B.mov</name>
            <start>-1</start>
            <end>200</end>
            <in>45</in>
            <out>145</out>
            <file id="file-2">
              <name>B.mov</name>
              <pathurl>file://localhost/C%3a/Footage/B.mov</pathurl>
              <media><video/></media>
            </file>
            <marker><comment>look</comment><name>Flash</name><in>60</in><out>-1</out></marker>
          </clipitem>
        </track>
      </video>
      <audio>
        <track>
          <clipitem id="clipitem-3">
            <name>A.mov</name>
            <start>0</start>
            <end>100</end>
            <in>10</in>
            <out>110</out>
            <file id="file-1"/>
            <sourcetrack><mediatype>audio</mediatype><trackindex>1</trackindex></sourcetrack>
            <link><linkclipref>clipitem-1</linkclipref><mediatype>video</mediatype></link>
            <link><linkclipref>clipitem-3</linkclipref><mediatype>audio</mediatype></link>
          </clipitem>
        </track>
      </audio>
    </media>
    <marker><name>Sequence Start</name><in>0</in><out>-1</out></marker>
  </sequence>
</xmeml>"#;
    let mut q = Project::new("x");
    let rep = import_timeline(doc, Format::Xmeml, &mut q, &ImportOptions::default()).unwrap();
    let s = q.sequence(rep.sequences[0]).unwrap();
    let rate = Rate::FPS_23_976;
    let f = |n: i64| Time::from_frames(n, rate);
    assert_eq!(s.settings.rate, rate);
    let v: Vec<(Time, Time, Option<Time>)> = s.video_tracks[0].items.iter().map(|i| (i.start, i.duration, i.source_in())).collect();
    assert_eq!(v, vec![(f(0), f(100), Some(f(10))), (f(100), f(100), Some(f(55)))]);
    let x = &s.video_tracks[0].transitions[0];
    assert_eq!((x.at, x.duration, x.align), (f(100), f(20), TransitionAlign::Center));
    assert_eq!(s.video_tracks[0].items[0].link, s.audio_tracks[0].items[0].link);
    assert!(s.video_tracks[0].items[0].link.is_some());
    // Clip marker at source frame 60 is 5 frames into B (B shows source 55 at its first frame).
    assert_eq!(s.video_tracks[0].items[1].markers[0].time, f(5));
    assert_eq!(s.markers[0].name, "Sequence Start");
    assert_eq!(q.media[0].path, r"C:\Footage\A.mov");
}

#[test]
fn fcpxml_split_edits_round_trip() {
    let rate = Rate::FPS_30;
    let mut fx = Fx::new(rate, 1920, 1080);
    let a = fx.clip(0, 60, 90, 0, Some(0), Some(0));
    let b = fx.clip(1, 300, 90, 90, Some(0), Some(0));
    let seq = fx.seq;
    // L cut: clip A's audio runs 15 frames into clip B.
    let d = fx.p.trim(seq, a[1], razor_core::ops::Edge::Tail, fx.f(15), razor_core::ops::TrimMode::Roll).unwrap();
    assert_eq!(d, fx.f(15));
    let out = fcpxml::export(&fx.p, fx.seq, &Default::default()).unwrap();
    assert!(out.text.contains("audioStart="), "{}", out.text);
    let (q, rep) = import(&out.text, Format::Fcpxml, rate);
    let got = Timeline::from_sequence(&q, rep.sequences[0]).unwrap().0;
    assert_same(&fx.timeline(), &got, Format::Fcpxml, &out.text);
    let _ = b;
}

#[test]
fn nested_and_multicam_flatten() {
    let mut fx = Fx::new(Rate::FPS_30, 1920, 1080);
    // Inner sequence: two clips.
    let inner = fx.p.add_sequence("Inner", SequenceSettings { width: 1920, height: 1080, rate: Rate::FPS_30, ..Default::default() });
    let iv = fx.p.sequence(inner).unwrap().video_tracks[0].id;
    let m0 = fx.m[0];
    fx.p.add_clip(inner, m0, Some(TimeRange::at(Time::ZERO, Time::from_frames(60, Rate::FPS_30))), Time::ZERO, Some(iv), None, PlaceMode::Overwrite).unwrap();
    let m1 = fx.m[1];
    fx.p.add_clip(inner, m1, Some(TimeRange::at(Time::from_frames(300, Rate::FPS_30), Time::from_frames(60, Rate::FPS_30))), Time::from_frames(60, Rate::FPS_30), Some(iv), None, PlaceMode::Overwrite).unwrap();
    // Nested item shows inner 30..100 at outer 10..80.
    let id: ItemId = fx.p.alloc();
    let item = Item {
        id,
        name: "Inner".into(),
        start: fx.f(10),
        duration: fx.f(70),
        kind: ItemKind::Nested { sequence: inner, source_in: fx.f(30), speed: Speed::default() },
        effects: fx.p.intrinsic_effects(true, false),
        enabled: true,
        link: None,
        group: None,
        label: Label::None,
        markers: vec![],
    };
    let (seq, v1) = (fx.seq, fx.v[0]);
    fx.p.place_item(seq, v1, item, PlaceMode::Overwrite).unwrap();
    let (mut tl, mut w) = Timeline::from_sequence(&fx.p, fx.seq).unwrap();
    tl.flatten_nested(&mut w);
    assert!(w.iter().any(|w| w.contains("flattened")));
    let s = model::summary(&tl);
    assert!(s.iter().any(|l| l.starts_with("V1 10..40 C:\\Test Media\\Capital Building 1.mov Video in=30")), "{s:?}");
    assert!(s.iter().any(|l| l.starts_with("V1 40..80 C:\\Test Media\\Capital Building 2.mov Video in=300")), "{s:?}");
}

#[test]
fn every_format_exports_and_parses_the_empty_sequence() {
    let p = Project::new("Empty");
    let seq = p.active_sequence.unwrap();
    for f in [Format::Fcpxml, Format::Otio, Format::Xmeml] {
        let out = export_sequence(&p, seq, f).unwrap();
        let mut q = Project::new("x");
        import_timeline(&out.text, f, &mut q, &ImportOptions::default()).unwrap();
    }
    let out = export_sequence(&p, seq, Format::Edl).unwrap();
    assert!(out.text.starts_with("TITLE: Sequence 1\nFCM: NON-DROP FRAME\n"));
}

/// With RAZOR_INTERCHANGE_OUT set, writes every format for each test rate there, for checking
/// with outside tools (the FCPXML DTD, OpenTimelineIO's own adapters).
#[test]
fn write_samples() {
    let Ok(dir) = std::env::var("RAZOR_INTERCHANGE_OUT") else { return };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    for rate in RATES {
        let tag = format!("{:.3}", rate.fps()).replace('.', "_");
        let fx = fcpxml_project(rate);
        let cut = cut_project(rate);
        let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        write(&format!("Full {tag}.fcpxml"), &fcpxml::export(&fx.p, fx.seq, &Default::default()).unwrap().text);
        write(&format!("Full {tag}.otio"), &otio::export(&fx.p, fx.seq).unwrap().text);
        write(&format!("Full {tag}.xml"), &xmeml::export(&fx.p, fx.seq, &Default::default()).unwrap().text);
        write(&format!("Cut {tag}.edl"), &edl::export(&cut.p, cut.seq, &Default::default()).unwrap().text);
        write(&format!("Cut {tag}.otio"), &otio::export(&cut.p, cut.seq).unwrap().text);
        write(&format!("Cut {tag}.fcpxml"), &fcpxml::export(&cut.p, cut.seq, &Default::default()).unwrap().text);
        write(&format!("Cut {tag}.xml"), &xmeml::export(&cut.p, cut.seq, &Default::default()).unwrap().text);
        // OpenTimelineIO's CMX reader refuses a dissolve from black on event 1; this one has
        // no head fade so the rest can be checked with it.
        let mut nf = cut_project(rate);
        let v1 = nf.v[0];
        let head = nf.p.sequence(nf.seq).unwrap().track(v1).unwrap().transitions.iter().find(|x| x.at == Time::ZERO).unwrap().id;
        nf.p.remove_transition(nf.seq, head).unwrap();
        let rich = rich_project(rate);
        write(&format!("Rich {tag}.fcpxml"), &fcpxml::export(&rich.fx.p, rich.fx.seq, &Default::default()).unwrap().text);
        write(&format!("Rich {tag}.otio"), &otio::export(&rich.fx.p, rich.fx.seq).unwrap().text);
        write(&format!("Rich {tag}.xml"), &xmeml::export(&rich.fx.p, rich.fx.seq, &Default::default()).unwrap().text);
        // OpenTimelineIO's FCPXML reader can't follow `video` elements that point at a
        // generator effect (Final Cut Pro's own Custom solid included), so a copy without
        // generators, shapes and adjustment layers lets it check everything else.
        let mut plain = rich_project(rate);
        let gens: Vec<ItemId> = plain.fx.p.sequence(plain.fx.seq).unwrap().items().filter(|i| matches!(i.kind, ItemKind::Generator(_) | ItemKind::Shape(_) | ItemKind::Adjustment)).map(|i| i.id).collect();
        plain.fx.p.remove_items(plain.fx.seq, &gens, false).unwrap();
        write(&format!("Rich No Generators {tag}.fcpxml"), &fcpxml::export(&plain.fx.p, plain.fx.seq, &Default::default()).unwrap().text);
        let st = storyline_project(rate);
        write(&format!("Storylines {tag}.fcpxml"), &fcpxml::export(&st.p, st.seq, &Default::default()).unwrap().text);
        write(&format!("Storylines {tag}.xml"), &xmeml::export(&st.p, st.seq, &Default::default()).unwrap().text);
        write(&format!("Storylines {tag}.otio"), &otio::export(&st.p, st.seq).unwrap().text);
        write(&format!("Cut No Head Fade {tag}.edl"), &edl::export(&nf.p, nf.seq, &Default::default()).unwrap().text);
    }
}

/// Real files made with ffmpeg on the render helper (testsrc2, smptebars, sine, and an HEVC
/// 10-bit iPhone-style clip stored 1920x1080 with a 90 degree display matrix). Skipped when the
/// folder isn't there.
const MEDIA_DIR: &str = r"F:\Space\Razor\TestMedia\interchange\Media";

#[test]
fn real_media_is_found_and_relinked() {
    let dir = std::path::Path::new(MEDIA_DIR);
    if !dir.join("IMG_4821.MOV").is_file() {
        eprintln!("skipped: no test media in {MEDIA_DIR}");
        return;
    }
    let rate = Rate::FPS_30;
    let mut p = Project::new("Real");
    let seq = p.active_sequence.unwrap();
    p.sequence_mut(seq).unwrap().name = "Real Cut".into();
    let files = [("Capital Building 1.mov", 10.0, true), ("Rink (wide) #3.mp4", 6.0, true), ("IMG_4821.MOV", 4.0, true), ("Music Bed.wav", 12.0, false)];
    let mut ids = vec![];
    for (n, secs, video) in files {
        let path = dir.join(n).to_string_lossy().into_owned();
        ids.push(add_media(&mut p, &path, secs, rate, video, true));
    }
    // The phone clip is stored landscape with a 90 degree turn, like an iPhone.
    p.media[2].info.video.as_mut().unwrap().rotation = 90;
    let s = p.sequence(seq).unwrap();
    let (v1, a1, a2) = (s.video_tracks[0].id, s.audio_tracks[0].id, s.audio_tracks[1].id);
    let f = |n: i64| Time::from_frames(n, rate);
    p.add_clip(seq, ids[0], Some(TimeRange::at(f(30), f(90))), f(0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
    p.add_clip(seq, ids[2], Some(TimeRange::at(f(0), f(60))), f(90), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
    p.add_clip(seq, ids[1], Some(TimeRange::at(f(15), f(45))), f(150), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
    p.add_clip(seq, ids[3], None, f(0), None, Some(a2), PlaceMode::Overwrite).unwrap();
    let before = Timeline::from_sequence(&p, seq).unwrap().0;
    for fmt in [Format::Edl, Format::Fcpxml, Format::Otio, Format::Xmeml] {
        let out = export_sequence(&p, seq, fmt).unwrap();
        let mut q = Project::new("x");
        let opts = ImportOptions { rate: Some(rate), size: Some((1080, 1920)), ..Default::default() };
        let rep = import_timeline(&out.text, fmt, &mut q, &opts).unwrap();
        assert!(rep.missing.is_empty(), "{fmt:?}: {:?}", rep.missing);
        assert!(q.media.iter().all(|m| !m.offline && std::path::Path::new(&m.path).is_file()));
        let got = Timeline::from_sequence(&q, rep.sequences[0]).unwrap().0;
        assert_same(&before, &got, fmt, &out.text);

        // Same document, media "moved": the folder in it doesn't exist any more. With the real
        // folder as a search folder everything is found again.
        let moved = out
            .text
            .replace(&MEDIA_DIR.replace('\\', "/"), "D:/Gone/Footage")
            .replace(MEDIA_DIR, r"D:\Gone\Footage")
            .replace("F:/Space/Razor/TestMedia/interchange/Media", "D:/Gone/Footage");
        assert_ne!(moved, out.text, "{fmt:?} document didn't mention the folder");
        let mut q = Project::new("x");
        let lost = import_timeline(&moved, fmt, &mut q, &opts).unwrap();
        assert_eq!(lost.missing.len(), 4, "{fmt:?}");
        let mut q = Project::new("x");
        let o2 = ImportOptions { search_dirs: vec![dir.parent().unwrap().to_path_buf()], ..opts };
        let found = import_timeline(&moved, fmt, &mut q, &o2).unwrap();
        assert!(found.missing.is_empty(), "{fmt:?}: {:?}", found.missing);
        let got = Timeline::from_sequence(&q, found.sequences[0]).unwrap().0;
        assert_same(&before, &got, fmt, &moved);
    }
}

/// A document claiming billions of audio streams used to make import allocate one
/// `AudioInfo` per stream and abort the whole app with an out-of-memory error.
#[test]
fn absurd_audio_stream_count_does_not_abort() {
    let fx = cut_project(Rate::FPS_29_97);
    let out = export_sequence(&fx.p, fx.seq, Format::Fcpxml).unwrap();
    let doc = out.text.replace("audioSources=\"1\"", "audioSources=\"4000000000\"");
    assert_ne!(doc, out.text, "sample has no audioSources to corrupt");
    let (q, _) = import(&doc, Format::Fcpxml, Rate::FPS_29_97);
    for m in &q.media {
        assert!(m.info.audio.len() <= 64, "{} audio streams", m.info.audio.len());
    }
}

/// Absurd numbers in a document (a 30-digit timecode hour, a speed of a million fps, a
/// rational with a huge numerator) used to overflow `Time` math: a panic in debug builds and a
/// wrapped, garbage timeline in release. They are now refused or clamped on import.
#[test]
fn absurd_numbers_import_without_overflow() {
    let fx = cut_project(Rate::FPS_29_97);
    let edl = export_sequence(&fx.p, fx.seq, Format::Edl).unwrap().text;
    let edl = edl.replacen("060.0", "999999999999.0", 1).replacen("01:00:04", "999999999999999:00:04", 1);
    let fcp = export_sequence(&fx.p, fx.seq, Format::Fcpxml).unwrap().text.replacen("offset=\"", "offset=\"99999999999999999999999999999999", 2);
    let otio = export_sequence(&fx.p, fx.seq, Format::Otio).unwrap().text.replacen("\"rate\": 2.0", "\"rate\": 1e300", 1).replacen("\"value\": ", "\"value\": 9999999999999999999", 3);
    let srt = "1\n99999999999999:00:01,000 --> 99999999999999:00:02,000\nx\n";
    for (f, t) in [(Format::Edl, edl), (Format::Fcpxml, fcp), (Format::Otio, otio)] {
        let mut q = Project::new("x");
        let _ = import_timeline(&t, f, &mut q, &ImportOptions { rate: Some(Rate::FPS_29_97), ..Default::default() });
    }
    let p = captions::parse_srt(srt, &Default::default(), &IdCounter::default());
    assert!(p.cues.is_empty());
}

// ---------------------------------------------------------------------------------------------
// The rich project: keyframes, a nested sequence with several tracks, a multicam clip,
// generators, a shape, an adjustment layer with an effect, captions and colored markers.

fn key(fx: &mut Fx, item: ItemId, kind: &str, name: &str, at: i64, v: Value, interp: Interp) {
    let e = fx.effect_id(item, kind);
    let t = fx.f(at);
    fx.p.set_keyframe(fx.seq, item, e, name, t, v, interp).unwrap();
}

fn gen_item(fx: &Fx, kind: ItemKind, at: i64, len: i64, name: &str) -> Item {
    Item {
        id: ItemId(0),
        name: name.into(),
        start: fx.f(at),
        duration: fx.f(len),
        kind,
        effects: fx.p.intrinsic_effects(true, false),
        enabled: true,
        link: None,
        group: None,
        label: Label::None,
        markers: vec![],
    }
}

fn place(fx: &mut Fx, track: TrackId, mut item: Item) -> ItemId {
    item.id = fx.p.alloc();
    let seq = fx.seq;
    fx.p.place_item(seq, track, item, PlaceMode::Overwrite).unwrap()
}

struct Rich {
    fx: Fx,
    inner: SequenceId,
}

fn rich_project(rate: Rate) -> Rich {
    let mut fx = Fx::new(rate, 1920, 1080);
    let fps = rate.nominal_fps() as i64;
    let seq = fx.seq;
    // V1/A1: a keyframed clip.
    let a = fx.clip(0, 2 * fps, 3 * fps, 0, Some(0), Some(0));
    key(&mut fx, a[0], "razor.opacity", "opacity", 0, Value::Float(0.0), Interp::EaseInOut);
    key(&mut fx, a[0], "razor.opacity", "opacity", fps, Value::Float(100.0), Interp::Linear);
    key(&mut fx, a[0], "razor.transform", "position", 0, Value::Vec2([0.5, 0.5]), Interp::Linear);
    key(&mut fx, a[0], "razor.transform", "position", 2 * fps, Value::Vec2([0.25, 0.625]), Interp::EaseOut);
    key(&mut fx, a[0], "razor.transform", "scale", 0, Value::Float(100.0), Interp::EaseIn);
    key(&mut fx, a[0], "razor.transform", "scale", 2 * fps, Value::Float(150.0), Interp::Linear);
    key(&mut fx, a[0], "razor.transform", "rotation", 0, Value::Float(0.0), Interp::Linear);
    key(&mut fx, a[0], "razor.transform", "rotation", 2 * fps, Value::Float(15.0), Interp::Linear);
    key(&mut fx, a[1], "razor.volume", "level", 0, Value::Float(-12.0), Interp::Linear);
    key(&mut fx, a[1], "razor.volume", "level", fps, Value::Float(0.0), Interp::Linear);
    fx.p.update_item(seq, a[0], |it| {
        it.markers.push(Marker { id: MarkerId(999_997), time: Time::from_frames(5, rate), duration: Time::ZERO, name: "flash".into(), note: String::new(), color: Label::Green, kind: MarkerKind::Standard });
    })
    .unwrap();

    // A nested sequence with two video tracks and audio, on V1/A1 at 3 s, linked.
    let inner = fx.p.add_sequence("Inner", SequenceSettings { width: 1920, height: 1080, rate, ..Default::default() });
    let (iv1, ia1) = {
        let s = fx.p.sequence(inner).unwrap();
        (s.video_tracks[0].id, s.audio_tracks[0].id)
    };
    let m1 = fx.m[1];
    let f = |n: i64| Time::from_frames(n, rate);
    fx.p.add_clip(inner, m1, Some(TimeRange::at(f(10 * fps), f(3 * fps))), Time::ZERO, Some(iv1), Some(ia1), PlaceMode::Overwrite).unwrap();
    let iv2 = fx.p.add_track(inner, TrackKind::Video, None).unwrap();
    let m2 = fx.m[2];
    fx.p.add_clip(inner, m2, Some(TimeRange::at(f(fps), f(fps))), f(fps / 2), Some(iv2), None, PlaceMode::Overwrite).unwrap();
    let link: LinkId = fx.p.alloc();
    let mut nv = gen_item(&fx, ItemKind::Nested { sequence: inner, source_in: f(fps / 2), speed: Speed::default() }, 3 * fps, 2 * fps, "Inner");
    nv.link = Some(link);
    let mut na = nv.clone();
    na.effects = fx.p.intrinsic_effects(false, true);
    let (v1, a1) = (fx.v[0], fx.a[0]);
    place(&mut fx, v1, nv);
    place(&mut fx, a1, na);

    // A multicam clip at 5 s: picture from angle 1, sound from angle 0.
    let (m0, m2) = (fx.m[0], fx.m[2]);
    let mc = fx.p.create_multicam("Cams", vec![(m0, Time::ZERO), (m2, f(fps))]).unwrap();
    fx.p.rename_angle(mc, 1, "Wide").unwrap();
    fx.p.add_multicam_clip(seq, mc, Some(TimeRange::at(f(2 * fps), f(2 * fps))), f(5 * fps), Some(v1), Some(a1), 1, Some(0), PlaceMode::Overwrite).unwrap();

    // V2: a gradient, a shape and an adjustment layer with a blur.
    let v2 = fx.v[1];
    let mut g = fx.p.new_effect("razor.gen.linear_gradient").unwrap();
    g.params.get_mut("start_color").unwrap().value = Value::Color(Rgba::rgb(1.0, 0.5, 0.0));
    let gi = gen_item(&fx, ItemKind::Generator(g), 0, fps, "Gradient");
    place(&mut fx, v2, gi);
    let shape = Shape { kind: ShapeKind::Rect { corner_radius: 12.0 }, rect: [0.1, 0.2, 0.3, 0.4], fill: Some(Rgba::rgb(0.0, 0.0, 1.0)), stroke: None };
    let si = gen_item(&fx, ItemKind::Shape(shape), fps, fps, "Box");
    place(&mut fx, v2, si);
    let ai = gen_item(&fx, ItemKind::Adjustment, 2 * fps, fps, "Blur Layer");
    let adj = place(&mut fx, v2, ai);
    fx.p.add_effect(seq, adj, "razor.blur.gaussian", None).unwrap();
    // A title with Razor-only animation.
    let t = place_title(&mut fx, 1, 4 * fps, 2 * fps, "Lower third");
    fx.p.update_item(seq, t, |it| {
        if let ItemKind::Title(t) = &mut it.kind {
            t.anim_in = TextAnim::SlideUp;
            t.style.background = Some((Rgba::rgb(0.1, 0.1, 0.1), 12.0));
        }
    })
    .unwrap();

    // A2: music with a volume ramp.
    let mu = fx.clip(3, 0, 7 * fps, 0, None, Some(1))[0];
    key(&mut fx, mu, "razor.volume", "level", 0, Value::Float(-30.0), Interp::Linear);
    key(&mut fx, mu, "razor.volume", "level", 2 * fps, Value::Float(-6.0), Interp::Linear);

    fx.p.add_marker(seq, fx.f(fps), "Intro", MarkerKind::Chapter, Label::Red).unwrap();
    fx.p.add_marker(seq, fx.f(4 * fps), "fix", MarkerKind::Todo, Label::Blue).unwrap();
    let ct = fx.p.add_caption_track(seq, "English", "en").unwrap();
    fx.p.add_cue(seq, ct, fx.f(fps / 2), fx.f(2 * fps), "Hello there").unwrap();
    fx.p.add_cue(seq, ct, fx.f(5 * fps / 2), fx.f(4 * fps), "Second line & more").unwrap();
    Rich { fx, inner }
}

/// Effects of every item in track order, ids cleared, for exact comparison.
fn effect_stacks(p: &Project, seq: SequenceId) -> Vec<String> {
    let s = p.sequence(seq).unwrap();
    let mut out = vec![];
    for t in s.video_tracks.iter().chain(s.audio_tracks.iter()) {
        for it in &t.items {
            let mut fx = it.effects.clone();
            for e in &mut fx {
                e.id = EffectId(0);
            }
            out.push(format!("{} {}", it.name, serde_json::to_string(&fx).unwrap()));
        }
    }
    out
}

fn captions_of(p: &Project, seq: SequenceId) -> Vec<String> {
    p.sequence(seq).unwrap().captions.iter().map(|c| {
        let mut c = c.clone();
        c.id = CaptionTrackId(0);
        for q in &mut c.cues {
            q.id = CueId(0);
        }
        serde_json::to_string(&c).unwrap()
    }).collect()
}

#[test]
fn otio_rich_round_trip_is_exact() {
    for rate in RATES {
        let r = rich_project(rate);
        let fx = &r.fx;
        let out = otio::export(&fx.p, fx.seq).unwrap();
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        let (q, rep) = import(&out.text, Format::Otio, rate);
        let got = Timeline::from_sequence(&q, rep.sequences[0]).unwrap().0;
        assert_same(&fx.timeline(), &got, Format::Otio, &out.text);
        assert_eq!(effect_stacks(&fx.p, fx.seq), effect_stacks(&q, rep.sequences[0]));
        assert_eq!(captions_of(&fx.p, fx.seq), captions_of(&q, rep.sequences[0]));
        // The nested sequence came back as a sequence of its own with every track.
        assert_eq!(rep.nested.len(), 1);
        assert_eq!(effect_stacks(&fx.p, r.inner), effect_stacks(&q, rep.nested[0]));
        assert_eq!(q.multicams.len(), 1);
        assert_eq!(q.multicams[0].angles[1].name, "Wide");
    }
}

#[test]
fn rich_summary_shows_everything() {
    let r = rich_project(Rate::FPS_30);
    let s = model::summary(&r.fx.timeline()).join("\n");
    for want in ["nested 0 \"Inner\"", "multicam 0 angle=1 audio=Some(0)", "generator razor.gen.linear_gradient", "shape ", "adjustment", "opacity{", "pos{", "scale{", "rot{", "vol{", "compound 0: V3", "multicam 0 angle \"Wide\"", "cue ", "Green", "Chapter", "title \"Lower third\""] {
        assert!(s.contains(want), "missing {want}:\n{s}");
    }
}

#[test]
fn fcpxml_rich_round_trip() {
    for rate in RATES {
        let r = rich_project(rate);
        let fx = &r.fx;
        let out = fcpxml::export(&fx.p, fx.seq, &fcpxml::FcpxmlOptions::default()).unwrap();
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        for want in ["<keyframeAnimation>", "<mc-clip ", "<ref-clip ", "<caption ", "<media id=", "<multicam ", fcpxml::SOLID_UID, "razor.gen.linear_gradient"] {
            if want == fcpxml::SOLID_UID {
                continue;
            }
            assert!(out.text.contains(want), "no {want} in\n{}", out.text);
        }
        let (q, rep) = import(&out.text, Format::Fcpxml, rate);
        let got = Timeline::from_sequence(&q, rep.sequences[0]).unwrap().0;
        assert_same(&fx.timeline(), &got, Format::Fcpxml, &out.text);
        assert_eq!(effect_stacks(&fx.p, fx.seq), effect_stacks(&q, rep.sequences[0]), "{}", out.text);
        assert_eq!(captions_of(&fx.p, fx.seq), captions_of(&q, rep.sequences[0]));
        assert_eq!(rep.nested.len(), 1);
        assert_eq!(effect_stacks(&fx.p, r.inner), effect_stacks(&q, rep.nested[0]));
        let s = q.sequence(rep.sequences[0]).unwrap();
        let ItemKind::Title(t) = &s.items().find(|i| matches!(i.kind, ItemKind::Title(_))).unwrap().kind else { unreachable!() };
        assert_eq!(t.anim_in, TextAnim::SlideUp);
    }
}

/// V1 cuts with an A1 crossfade and no dissolve above it; V2 with a dip to black between two
/// touching clips plus a fade in and out; two crossfading music clips on A2.
fn storyline_project(rate: Rate) -> Fx {
    let mut fx = Fx::new(rate, 1920, 1080);
    let fps = rate.nominal_fps() as i64;
    let seq = fx.seq;
    let (v1, v2, a1, a2) = (fx.v[0], fx.v[1], fx.a[0], fx.a[1]);
    fx.clip(0, 0, 3 * fps, 0, Some(0), Some(0));
    fx.clip(1, 0, 3 * fps, 3 * fps, Some(0), Some(0));
    // A1 crossfade at the plain V1 cut.
    fx.p.add_transition(seq, a1, fx.f(3 * fps), "razor.transition.audio_crossfade", fx.f(10), TransitionAlign::Center).unwrap();
    // V2: two touching clips with a dip to black between, fade in and fade out.
    fx.clip(2, 0, 2 * fps, fps, Some(1), None);
    fx.clip(2, 10 * fps, 2 * fps, 3 * fps, Some(1), None);
    fx.p.add_transition(seq, v2, fx.f(3 * fps), "razor.transition.dip_to_black", fx.f(12), TransitionAlign::Center).unwrap();
    fx.p.add_transition(seq, v2, fx.f(fps), "razor.transition.cross_dissolve", fx.f(8), TransitionAlign::StartAtCut).unwrap();
    fx.p.add_transition(seq, v2, fx.f(5 * fps), "razor.transition.cross_dissolve", fx.f(8), TransitionAlign::EndAtCut).unwrap();
    // A2: two music clips crossfading.
    fx.clip(3, 0, 3 * fps, 0, None, Some(1));
    fx.clip(3, 20 * fps, 3 * fps, 3 * fps, None, Some(1));
    fx.p.add_transition(seq, a2, fx.f(3 * fps), "razor.transition.audio_crossfade", fx.f(16), TransitionAlign::Center).unwrap();
    let _ = v1;
    fx
}

/// Transitions FCPXML only holds in connected storylines: a dissolve and fades on V2, an
/// audio-only crossfade between two music clips on A2, and an A1 crossfade with no V1 dissolve
/// above it (so that A1 audio is written as connected clips instead of riding in V1).
#[test]
fn fcpxml_storyline_transitions_round_trip() {
    for rate in RATES {
        let fx = storyline_project(rate);
        let out = fcpxml::export(&fx.p, fx.seq, &Default::default()).unwrap();
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        assert!(out.text.contains("<spine lane=\"1\""), "{}", out.text);
        assert!(out.text.contains("<spine lane=\"-2\""), "{}", out.text);
        assert!(out.text.contains("name=\"Dip to Black\""), "{}", out.text);
        assert!(out.text.contains("uid=\"FFAudioTransition\""), "{}", out.text);
        let (q, rep) = import(&out.text, Format::Fcpxml, rate);
        let got = Timeline::from_sequence(&q, rep.sequences[0]).unwrap().0;
        assert_same(&fx.timeline(), &got, Format::Fcpxml, &out.text);
    }
}

/// What Final Cut Pro itself writes for captions, multicam, its Custom solid, keyframes (with
/// a fade handle Razor doesn't have) and a title from a template other than Basic Title.
#[test]
fn fcpxml_final_cut_extras() {
    let doc = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE fcpxml>
<fcpxml version="1.10">
  <resources>
    <format id="r1" name="FFVideoFormat1080p30" frameDuration="100/3000s" width="1920" height="1080"/>
    <asset id="r2" name="CamA" start="0s" duration="60s" hasVideo="1" hasAudio="1" format="r1" audioSources="1" audioChannels="2" audioRate="48000">
      <media-rep kind="original-media" src="file:///Volumes/Shoot/CamA.mov"/>
    </asset>
    <asset id="r3" name="CamB" start="0s" duration="60s" hasVideo="1" hasAudio="1" format="r1" audioSources="1" audioChannels="2" audioRate="48000">
      <media-rep kind="original-media" src="file:///Volumes/Shoot/CamB.mov"/>
    </asset>
    <effect id="r4" name="Custom" uid=".../Generators.localized/Solids.localized/Custom.localized/Custom.motn"/>
    <effect id="r5" name="Lower Third" uid=".../Titles.localized/Lower Thirds.localized/Lower Third.localized/Lower Third.moti"/>
    <media id="r6" name="Interview MC">
      <multicam format="r1" tcStart="0s">
        <mc-angle name="Cam A" angleID="vx767AypQ4KHHxVD6YFRdg">
          <asset-clip ref="r2" offset="0s" name="CamA" duration="60s"/>
        </mc-angle>
        <mc-angle name="Cam B" angleID="Qn2fLgB1Rm6pZ0e9x7aWkA">
          <gap name="Gap" offset="0s" start="3600s" duration="2s"/>
          <asset-clip ref="r3" offset="2s" name="CamB" duration="58s"/>
        </mc-angle>
      </multicam>
    </media>
  </resources>
  <library>
    <event name="Shoot">
      <project name="Extras">
        <sequence format="r1" duration="20s" tcStart="0s" tcFormat="NDF" audioLayout="stereo" audioRate="48k">
          <spine>
            <asset-clip ref="r2" offset="0s" name="Open" start="10s" duration="5s" format="r1" tcFormat="NDF" audioRole="dialogue">
              <adjust-transform>
                <param name="position">
                  <keyframeAnimation>
                    <keyframe time="10s" value="0 0"/>
                    <keyframe time="12s" value="17.777778 -10" interp="easeOut" curve="smooth"/>
                  </keyframeAnimation>
                </param>
              </adjust-transform>
              <adjust-volume>
                <param name="amount">
                  <fadeOut type="easeIn" duration="1s"/>
                  <keyframeAnimation>
                    <keyframe time="10s" value="0dB"/>
                    <keyframe time="11s" value="-3dB"/>
                  </keyframeAnimation>
                </param>
              </adjust-volume>
              <caption lane="1" offset="11s" name="Hi" start="3600s" duration="2s" role="iTT?captionFormat=ITT.en">
                <text placement="bottom"><text-style ref="ts1">Hi there</text-style></text>
                <text-style-def id="ts1"><text-style font=".AppleSystemUIFont" fontSize="13" fontFace="Regular" fontColor="1 1 1 1" backgroundColor="0 0 0 1"/></text-style-def>
              </caption>
              <title ref="r5" lane="1" offset="12s" name="Name Key" start="3600s" duration="2s">
                <text><text-style ref="ts2">Jane Doe</text-style></text>
                <text><text-style ref="ts2">Director</text-style></text>
                <text-style-def id="ts2"><text-style font="Helvetica" fontSize="50" fontColor="1 1 1 1"/></text-style-def>
              </title>
            </asset-clip>
            <mc-clip ref="r6" offset="5s" name="Interview MC" start="4s" duration="10s">
              <mc-source angleID="Qn2fLgB1Rm6pZ0e9x7aWkA" srcEnable="video"/>
              <mc-source angleID="vx767AypQ4KHHxVD6YFRdg" srcEnable="audio"/>
            </mc-clip>
            <video ref="r4" offset="15s" name="Blue" start="3600s" duration="5s">
              <param name="Color" key="9999/10008/10006/2/1/1" value="0.1 0.2 0.8"/>
            </video>
          </spine>
        </sequence>
      </project>
    </event>
  </library>
</fcpxml>"#;
    let mut q = Project::new("x");
    let rep = import_timeline(doc, Format::Fcpxml, &mut q, &ImportOptions::default()).unwrap();
    let s = q.sequence(rep.sequences[0]).unwrap();
    let rate = Rate::FPS_30;
    let f = |n: i64| Time::from_frames(n, rate);
    let v1 = &s.video_tracks[0].items;
    assert_eq!(v1.len(), 3);
    // Keyframed position: 17.777778% of the height right is 0.1 of the width.
    let tr = v1[0].effect("razor.transform").unwrap().param("position").unwrap();
    assert_eq!(tr.keys.len(), 2);
    assert_eq!(tr.keys[1].t, f(60));
    let p = tr.keys[1].v.as_vec2();
    assert!((p[0] - 0.6).abs() < 1e-6 && (p[1] - 0.6).abs() < 1e-9, "{p:?}");
    assert_eq!(tr.keys[1].interp, Interp::EaseOut);
    let vol = s.audio_tracks[0].items[0].effect("razor.volume").unwrap().param("level").unwrap();
    assert_eq!(vol.keys.iter().map(|k| (k.t, k.v.f())).collect::<Vec<_>>(), vec![(f(0), 0.0), (f(30), -3.0)]);
    // Multicam: picture from Cam B, sound from Cam A, multicam time 4 s.
    let ItemKind::Multicam { multicam, source_in, angle, .. } = &v1[1].kind else { panic!("{:?}", v1[1].kind) };
    assert_eq!((*source_in, *angle), (f(120), 1));
    let mc = q.multicam(*multicam).unwrap();
    assert_eq!(mc.angles.iter().map(|a| (a.name.as_str(), a.offset)).collect::<Vec<_>>(), vec![("Cam A", Time::ZERO), ("Cam B", -f(60))]);
    let audio_mc = s.audio_tracks[0].items.iter().find(|i| matches!(i.kind, ItemKind::Multicam { .. })).unwrap();
    assert!(matches!(audio_mc.kind, ItemKind::Multicam { audio_angle: Some(0), .. }));
    assert_eq!(audio_mc.link, v1[1].link);
    // The Custom solid.
    let ItemKind::Generator(g) = &v1[2].kind else { panic!() };
    assert_eq!(g.kind, "razor.gen.solid");
    assert_eq!(g.get("color", Time::ZERO).unwrap().as_color(), Rgba::rgb(0.1, 0.2, 0.8));
    // The lower third keeps both lines of text.
    let t = s.video_tracks[1].items.iter().find_map(|i| if let ItemKind::Title(t) = &i.kind { Some(t) } else { None }).unwrap();
    assert_eq!(t.text, "Jane Doe\nDirector");
    assert!(rep.warnings.iter().any(|w| w.contains("Lower Third")), "{:?}", rep.warnings);
    // The caption.
    assert_eq!(s.captions.len(), 1);
    let c = &s.captions[0];
    assert_eq!(c.language, "en");
    assert_eq!(c.cues.iter().map(|q| (q.start, q.end, q.text.as_str())).collect::<Vec<_>>(), vec![(f(30), f(90), "Hi there")]);
}

fn linear_keys(l: &mut XLook) {
    fn lin<T>(v: &mut [XKey<T>]) {
        for k in v {
            k.interp = Interp::Linear;
        }
    }
    lin(&mut l.keys.opacity);
    lin(&mut l.keys.position);
    lin(&mut l.keys.scale);
    lin(&mut l.keys.rotation);
    lin(&mut l.keys.volume_db);
}

/// What Premiere XML is documented to keep of the rich project: multicam as its active angle,
/// no generators other than color mattes and text, no shapes or adjustment layers, linear
/// keys, plain markers, no captions.
fn xmeml_expectation(mut tl: Timeline) -> Timeline {
    let mut w = vec![];
    tl.flatten_multicam(&mut w);
    tl.captions.clear();
    let n = tl.compounds.len();
    for i in 0..=n {
        let p = if i == n { &mut tl } else { &mut tl.compounds[i] };
        for m in &mut p.markers {
            m.color = Label::None;
            m.kind = MarkerKind::Standard;
        }
        for t in p.video.iter_mut().chain(p.audio.iter_mut()) {
            t.clips.retain(|c| c.content.is_plain() || matches!(c.content, XContent::Nested { .. }));
            for c in &mut t.clips {
                linear_keys(&mut c.look);
                for m in &mut c.markers {
                    m.color = Label::None;
                }
            }
        }
    }
    tl
}

#[test]
fn xmeml_rich_round_trip() {
    for rate in RATES {
        let r = rich_project(rate);
        let fx = &r.fx;
        let out = xmeml::export(&fx.p, fx.seq, &xmeml::XmemlOptions::default()).unwrap();
        for want in ["multicam clips exported as their active angle", "keyframe easing", "captions", "shapes, adjustment layers"] {
            assert!(out.warnings.iter().any(|w| w.contains(want)), "no warning about {want}: {:?}", out.warnings);
        }
        assert!(out.text.contains("<keyframe>"), "{}", out.text);
        assert_eq!(out.text.matches("<sequence id=\"sequence-2\">").count(), 1);
        assert_eq!(out.text.matches("<sequence id=\"sequence-2\"/>").count(), 1);
        let (q, rep) = import(&out.text, Format::Xmeml, rate);
        let got = Timeline::from_sequence(&q, rep.sequences[0]).unwrap().0;
        assert_same(&xmeml_expectation(fx.timeline()), &got, Format::Xmeml, &out.text);
        // The nested sequence keeps both of its video tracks.
        assert_eq!(rep.nested.len(), 1);
        let n = q.sequence(rep.nested[0]).unwrap();
        assert_eq!(n.video_tracks.iter().filter(|t| !t.items.is_empty()).count(), 2);
    }
}

/// Center offsets are fractions of the clip's own media: a 3840x2160 clip in a 1920x1080
/// sequence moved 480 px right is 0.125, not 0.25.
#[test]
fn xmeml_center_uses_media_size() {
    let rate = Rate::FPS_30;
    let mut fx = Fx::new(rate, 1920, 1080);
    fx.p.media[0].info.video.as_mut().unwrap().width = 3840;
    fx.p.media[0].info.video.as_mut().unwrap().height = 2160;
    let ids = fx.clip(0, 0, 30, 0, Some(0), None);
    fx.set(ids[0], "razor.transform", "position", Value::Vec2([0.75, 0.5]));
    let out = xmeml::export(&fx.p, fx.seq, &Default::default()).unwrap();
    assert!(out.text.contains("<horiz>0.125</horiz>"), "{}", out.text);
    let (q, rep) = import(&out.text, Format::Xmeml, rate);
    let got = Timeline::from_sequence(&q, rep.sequences[0]).unwrap().0;
    assert_same(&fx.timeline(), &got, Format::Xmeml, &out.text);
}

/// Outside opinions, run when the tools are there:
/// - RAZOR_FCPXML_DTD: path to Apple's FCPXMLv1_10.dtd. Every FCPXML these tests make is
///   validated with `xmllint --dtdvalid`.
/// - RAZOR_OTIO_PYTHON: a Python with `opentimelineio` and its fcp_xml, fcpx_xml adapters.
///   Every OTIO, Premiere XML and (generator-free) FCPXML file is read with OTIO's own
///   adapters, and the OTIO and Premiere XML ones must come out as long as the timeline.
#[test]
fn outside_validators() {
    let dtd = std::env::var("RAZOR_FCPXML_DTD").ok();
    let py = std::env::var("RAZOR_OTIO_PYTHON").ok();
    if dtd.is_none() && py.is_none() {
        eprintln!("skipped: set RAZOR_FCPXML_DTD and/or RAZOR_OTIO_PYTHON");
        return;
    }
    let dir = std::env::temp_dir().join(format!("razor-interchange-validate-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut files: Vec<(std::path::PathBuf, Time)> = vec![];
    for rate in RATES {
        let tag = format!("{:.3}", rate.fps()).replace('.', "_");
        let mut plain = rich_project(rate);
        let gens: Vec<ItemId> = plain.fx.p.sequence(plain.fx.seq).unwrap().items().filter(|i| matches!(i.kind, ItemKind::Generator(_) | ItemKind::Shape(_) | ItemKind::Adjustment)).map(|i| i.id).collect();
        plain.fx.p.remove_items(plain.fx.seq, &gens, false).unwrap();
        let projects: Vec<(&str, Project, SequenceId)> = vec![
            ("cut", cut_project(rate).p, cut_project(rate).seq),
            ("full", fcpxml_project(rate).p, fcpxml_project(rate).seq),
            ("rich", rich_project(rate).fx.p, rich_project(rate).fx.seq),
            ("plain", plain.fx.p, plain.fx.seq),
            ("storylines", storyline_project(rate).p, storyline_project(rate).seq),
        ];
        for (name, p, seq) in &projects {
            let end = p.sequence(*seq).unwrap().duration();
            for f in [Format::Fcpxml, Format::Otio, Format::Xmeml] {
                let path = dir.join(format!("{name} {tag}.{}", f.extension()));
                std::fs::write(&path, export_sequence(p, *seq, f).unwrap().text).unwrap();
                files.push((path, end));
            }
        }
    }
    if let Some(dtd) = &dtd {
        for (f, _) in files.iter().filter(|f| f.0.extension().unwrap() == "fcpxml") {
            let out = std::process::Command::new("xmllint").arg("--noout").arg("--dtdvalid").arg(dtd).arg(f).output().expect("xmllint");
            assert!(out.status.success(), "{} isn't valid FCPXML 1.10:\n{}", f.display(), String::from_utf8_lossy(&out.stderr));
        }
    }
    if let Some(py) = &py {
        let script = r#"
import sys, opentimelineio as otio
path, ext = sys.argv[1], sys.argv[1].rsplit('.', 1)[1]
ad = {'otio': 'otio_json', 'xml': 'fcp_xml', 'fcpxml': 'fcpx_xml'}[ext]
t = otio.adapters.read_from_file(path, adapter_name=ad)
tl = t if isinstance(t, otio.schema.Timeline) else next(iter(t.find_children(descended_from_type=otio.schema.Timeline)))
print(tl.duration().to_seconds())
"#;
        for (f, end) in &files {
            // OTIO's FCPXML reader can't follow `video` elements on generator effects (Final
            // Cut Pro's own Custom solid included); "plain" is the rich project without them.
            if f.extension().unwrap() == "fcpxml" && f.file_name().unwrap().to_string_lossy().starts_with("rich ") {
                continue;
            }
            let out = std::process::Command::new(py).arg("-I").arg("-c").arg(script).arg(f).output().expect("python");
            assert!(out.status.success(), "OpenTimelineIO can't read {}:\n{}", f.display(), String::from_utf8_lossy(&out.stderr));
            let secs: f64 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
            // OTIO's FCPXML reader rounds NTSC times to whole-number rates; the others are exact.
            if f.extension().unwrap() != "fcpxml" {
                assert!((secs - end.secs()).abs() < 0.05, "{}: OTIO reads {secs} s, Razor wrote {} s", f.display(), end.secs());
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A nested sequence's sound crossfading into music on A2: an audio storyline holding a
/// compound clip.
#[test]
fn fcpxml_nested_audio_in_a_storyline() {
    let rate = Rate::FPS_25;
    let mut fx = Fx::new(rate, 1920, 1080);
    let inner = fx.p.add_sequence("Sound Bed", SequenceSettings { width: 1920, height: 1080, rate, ..Default::default() });
    let ia = fx.p.sequence(inner).unwrap().audio_tracks[0].id;
    let m3 = fx.m[3];
    fx.p.add_clip(inner, m3, Some(TimeRange::at(Time::ZERO, fx.f(100))), Time::ZERO, None, Some(ia), PlaceMode::Overwrite).unwrap();
    let mut n = gen_item(&fx, ItemKind::Nested { sequence: inner, source_in: fx.f(10), speed: Speed::default() }, 0, 50, "Sound Bed");
    n.effects = fx.p.intrinsic_effects(false, true);
    let a2 = fx.a[1];
    place(&mut fx, a2, n);
    fx.clip(3, 200, 50, 50, None, Some(1));
    fx.p.add_transition(fx.seq, a2, fx.f(50), "razor.transition.audio_crossfade", fx.f(10), TransitionAlign::Center).unwrap();
    fx.clip(0, 0, 100, 0, Some(0), Some(0));
    let out = fcpxml::export(&fx.p, fx.seq, &Default::default()).unwrap();
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    assert!(out.text.contains("srcEnable=\"audio\""), "{}", out.text);
    let (q, rep) = import(&out.text, Format::Fcpxml, rate);
    let got = Timeline::from_sequence(&q, rep.sequences[0]).unwrap().0;
    assert_same(&fx.timeline(), &got, Format::Fcpxml, &out.text);
}

#[test]
fn fcpxml_reports_what_it_drops() {
    let rate = Rate::FPS_30;
    let mut fx = Fx::new(rate, 1920, 1080);
    let ids = fx.clip(0, 0, 60, 0, Some(0), None);
    key(&mut fx, ids[0], "razor.transform", "crop_left", 0, Value::Float(0.0), Interp::Linear);
    key(&mut fx, ids[0], "razor.transform", "crop_left", 30, Value::Float(20.0), Interp::Linear);
    fx.set(ids[0], "razor.transform", "flip_h", Value::Bool(true));
    let out = fcpxml::export(&fx.p, fx.seq, &Default::default()).unwrap();
    assert!(out.warnings.iter().any(|w| w.contains("crop keyframes")), "{:?}", out.warnings);
    assert!(out.warnings.iter().any(|w| w.contains("flips")), "{:?}", out.warnings);
    assert!(otio::export(&fx.p, fx.seq).unwrap().warnings.is_empty());
}

/// Premiere's keyframes: `when` in source frames, starting at the clip's `in`.
#[test]
fn xmeml_premiere_keyframes() {
    let doc = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE xmeml>
<xmeml version="4">
  <sequence id="sequence-1">
    <name>Keys</name>
    <rate><timebase>25</timebase><ntsc>FALSE</ntsc></rate>
    <media>
      <video>
        <format><samplecharacteristics><width>1920</width><height>1080</height></samplecharacteristics></format>
        <track>
          <clipitem id="clipitem-1">
            <name>A.mov</name>
            <rate><timebase>25</timebase><ntsc>FALSE</ntsc></rate>
            <start>0</start><end>100</end><in>500</in><out>600</out>
            <file id="file-1"><name>A.mov</name><pathurl>file://localhost/D%3a/A.mov</pathurl>
              <media><video><samplecharacteristics><width>1920</width><height>1080</height></samplecharacteristics></video><audio><channelcount>2</channelcount></audio></media></file>
            <filter><effect><name>Opacity</name><effectid>opacity</effectid><effecttype>motion</effecttype><mediatype>video</mediatype>
              <parameter authoringApp="PremierePro"><parameterid>opacity</parameterid><name>Opacity</name><valuemin>0</valuemin><valuemax>100</valuemax><value>100</value>
                <keyframe><when>500</when><value>0</value></keyframe>
                <keyframe><when>525</when><value>100</value></keyframe>
              </parameter></effect></filter>
            <filter><effect><name>Basic Motion</name><effectid>basic</effectid><effecttype>motion</effecttype><mediatype>video</mediatype>
              <parameter authoringApp="PremierePro"><parameterid>scale</parameterid><name>Scale</name><value>100</value>
                <keyframe><when>550</when><value>100</value></keyframe>
                <keyframe><when>600</when><value>120</value></keyframe>
              </parameter>
              <parameter authoringApp="PremierePro"><parameterid>center</parameterid><name>Center</name><value><horiz>0</horiz><vert>0</vert></value>
                <keyframe><when>500</when><value><horiz>0</horiz><vert>0</vert></value></keyframe>
                <keyframe><when>600</when><value><horiz>-0.25</horiz><vert>0.1</vert></value></keyframe>
              </parameter></effect></filter>
          </clipitem>
        </track>
      </video>
      <audio>
        <track>
          <clipitem id="clipitem-2">
            <name>A.mov</name>
            <start>0</start><end>100</end><in>500</in><out>600</out>
            <file id="file-1"/>
            <filter><effect><name>Audio Levels</name><effectid>audiolevels</effectid><effecttype>audiolevels</effecttype><mediatype>audio</mediatype>
              <parameter authoringApp="PremierePro"><parameterid>level</parameterid><name>Level</name><value>1</value>
                <keyframe><when>575</when><value>1</value></keyframe>
                <keyframe><when>600</when><value>0.5011872336</value></keyframe>
              </parameter></effect></filter>
          </clipitem>
        </track>
      </audio>
    </media>
  </sequence>
</xmeml>"#;
    let mut q = Project::new("x");
    let rep = import_timeline(doc, Format::Xmeml, &mut q, &ImportOptions::default()).unwrap();
    let s = q.sequence(rep.sequences[0]).unwrap();
    let f = |n: i64| Time::from_frames(n, Rate::FPS_25);
    let v = &s.video_tracks[0].items[0];
    let op = v.effect("razor.opacity").unwrap().param("opacity").unwrap();
    assert_eq!(op.keys.iter().map(|k| (k.t, k.v.f())).collect::<Vec<_>>(), vec![(f(0), 0.0), (f(25), 100.0)]);
    let sc = v.effect("razor.transform").unwrap().param("scale").unwrap();
    assert_eq!(sc.keys.iter().map(|k| (k.t, k.v.f())).collect::<Vec<_>>(), vec![(f(50), 100.0), (f(100), 120.0)]);
    let pos = v.effect("razor.transform").unwrap().param("position").unwrap();
    assert_eq!(pos.keys[1].v.as_vec2(), [0.25, 0.6]);
    let lv = s.audio_tracks[0].items[0].effect("razor.volume").unwrap().param("level").unwrap();
    assert_eq!(lv.keys.iter().map(|k| (k.t, k.v.f())).collect::<Vec<_>>(), vec![(f(75), 0.0), (f(100), -6.0)]);
}
