//! Shared by the project-file tests: a project that uses most of the model, and a tiny
//! deterministic random generator.

#![allow(dead_code)]

use razor_core::ops::*;
use razor_core::*;

pub struct Lcg(pub u64);

impl Lcg {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
    pub fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
}

pub fn f(n: i64) -> Time {
    Time::from_frames(n, Rate::FPS_30)
}

pub fn info(len: Time, video: bool, audio: u32) -> MediaInfo {
    MediaInfo {
        kind: if video { MediaKind::Video } else { MediaKind::Audio },
        duration: len,
        video: video.then(|| VideoInfo { width: 1920, height: 1080, rate: Rate::FPS_30, codec: "h264".into(), bit_depth: 8, ..Default::default() }),
        audio: (0..audio).map(|i| AudioInfo { stream_index: i + 1, sample_rate: 48_000, channels: 2, codec: "aac".into() }).collect(),
        container: "mp4".into(),
        creation_time: Some("2026-12-08T21:14:03Z".into()),
        timecode: None,
        file_size: 123_456,
    }
}

/// A project touching most of the model: bins, smart bins, subclips, media markers, a
/// multicam, clips with effects and keyframes, speed, reverse, a nest, titles, generators,
/// adjustment layers, transitions, captions, markers, links, groups, marks, title styles.
pub fn rich() -> Project {
    let mut p = Project::new("Mustangs Reel");
    let seq = p.active_sequence.unwrap();
    let bin = p.add_bin("Game", None).unwrap();
    let sub = p.add_bin("Angles", Some(bin)).unwrap();
    let cam = p.import_media(r"F:\Space\Razor\TestMedia\core-ops\cam.mov", info(Time::from_secs(40.0), true, 1), Some(bin)).unwrap();
    let mut cam2_info = info(Time::from_secs(25.0), true, 2);
    cam2_info.timecode = Some("00:00:58;00".into());
    cam2_info.video.as_mut().unwrap().rate = Rate::FPS_29_97;
    let cam2 = p.import_media(r"F:\Space\Razor\TestMedia\core-ops\cam2.mp4", cam2_info, Some(sub)).unwrap();
    let music = p.import_media(r"F:\Space\Razor\TestMedia\core-ops\music.mp3", info(Time::from_secs(90.0), false, 1), None).unwrap();
    let logo = p.import_media(r"F:\Space\Razor\TestMedia\core-ops\logo.png", MediaInfo { kind: MediaKind::Image, ..info(Time::MAX, true, 0) }, None).unwrap();
    p.add_media_marker(cam, Time::from_secs(2.0), "Kickoff", MarkerKind::Standard, Label::Green).unwrap();
    p.create_subclip(cam, TimeRange::new(Time::from_secs(1.0), Time::from_secs(5.0)), "Kickoff", Some(bin)).unwrap();
    p.add_smart_bin("Favorites", SmartRule::Rating { rating: Rating::Favorite });
    p.save_title_style("Lower third", TextStyle::default());
    p.add_track(seq, TrackKind::Video, None).unwrap();
    p.add_track(seq, TrackKind::Audio, None).unwrap();
    let mc = p.create_multicam("Game", vec![(cam, Time::ZERO), (cam2, Time::from_secs(3.0))]).unwrap();
    let s = p.sequence(seq).unwrap();
    let (v, a): (Vec<TrackId>, Vec<TrackId>) = (s.video_tracks.iter().map(|t| t.id).collect(), s.audio_tracks.iter().map(|t| t.id).collect());
    let first = p.add_clip(seq, cam, Some(TimeRange::new(f(0), f(300))), f(0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
    p.add_clip(seq, cam2, Some(TimeRange::new(f(30), f(200))), f(300), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
    p.add_clip(seq, music, None, f(0), None, Some(a[2]), PlaceMode::Overwrite).unwrap();
    p.add_clip(seq, logo, None, f(60), Some(v[1]), None, PlaceMode::Overwrite).unwrap();
    p.add_text(seq, v[2], f(15), f(45), "TITLE").unwrap();
    p.add_generator(seq, v[2], f(100), f(30), "razor.gen.solid").unwrap();
    p.add_adjustment_layer(seq, v[1], f(400), f(60)).unwrap();
    p.add_transition(seq, v[0], f(300), "razor.transition.cross_dissolve", f(10), TransitionAlign::Center).unwrap();
    let ct = p.add_caption_track(seq, "Auto", "en").unwrap();
    let words: Vec<Word> = (0..40).map(|i| Word { start: f(i * 20), end: f(i * 20 + 12), text: format!("word{i}") }).collect();
    let tw = p.timeline_words(seq, cam, &words);
    p.set_cues_from_words(seq, ct, &tw, &CueRules::social()).unwrap();
    p.add_marker(seq, f(200), "Goal", MarkerKind::Chapter, Label::Red).unwrap();
    p.set_marks(seq, Some(f(10)), Some(f(400))).unwrap();

    let first_video = first.iter().copied().find(|id| p.sequence(seq).unwrap().video_tracks[0].items.iter().any(|i| i.id == *id)).unwrap();
    let blur = p.add_effect(seq, first_video, "razor.blur.gaussian", None).unwrap();
    p.set_keyframe(seq, first_video, blur, "radius", f(0), Value::Float(0.0), Interp::Linear).unwrap();
    p.set_keyframe(seq, first_video, blur, "radius", f(30), Value::Float(12.0), Interp::EaseInOut).unwrap();
    p.add_item_marker(seq, first_video, f(5), "Look", MarkerKind::Todo, Label::Yellow).unwrap();
    let second = p.sequence(seq).unwrap().video_tracks[0].items[1].id;
    p.set_speed(seq, second, 0.5, true, false).unwrap();

    // A nested sequence with a multicam clip in it.
    let inner = p.add_sequence("B-roll", SequenceSettings::default());
    let iv = p.sequence(inner).unwrap().video_tracks[0].id;
    p.add_multicam_clip(inner, mc, Some(TimeRange::new(f(0), f(90))), f(0), Some(iv), None, 1, None, PlaceMode::Overwrite).unwrap();
    let ia = p.sequence(inner).unwrap().audio_tracks[0].id;
    p.add_clip(inner, music, Some(TimeRange::new(f(0), f(90))), f(0), None, Some(ia), PlaceMode::Overwrite).unwrap();
    let nested_items: Vec<ItemId> = p.sequence(inner).unwrap().items().map(|i| i.id).collect();
    p.group_items(inner, &nested_items).unwrap();
    // Nest the logo on V2 (a compound clip in the main sequence).
    let logo_item = p.sequence(seq).unwrap().video_tracks[1].items[0].id;
    p.nest_items(seq, &[logo_item], "Logo nest").unwrap();
    p.active_sequence = Some(seq);
    if let Err(e) = p.validate() {
        panic!("rich project invalid: {e:?}");
    }
    p
}

pub fn fixtures_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures")
}

pub fn fixture(name: &str) -> String {
    std::fs::read_to_string(fixtures_dir().join(name)).unwrap_or_else(|e| panic!("fixture {name}: {e}"))
}

/// Folder for a test's files, under the build's temp dir (on F: on Baron's PC).
pub fn scratch(name: &str) -> std::path::PathBuf {
    let d = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("project-files").join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
