//! Regression tests from the independent review pass. Each one failed before its fix.

use razor_core::ops::*;
use razor_core::*;

const R30: Rate = Rate::FPS_30;

fn f(n: i64) -> Time {
    Time::from_frames(n, R30)
}

fn info(len: Time, video: bool, audio: u32) -> MediaInfo {
    MediaInfo {
        kind: if video { MediaKind::Video } else { MediaKind::Audio },
        duration: len,
        video: video.then(|| VideoInfo { width: 1920, height: 1080, rate: R30, ..Default::default() }),
        audio: (0..audio).map(|i| AudioInfo { stream_index: i + 1, sample_rate: 48_000, channels: 2, codec: "aac".into() }).collect(),
        container: "mp4".into(),
        creation_time: None,
        timecode: None,
        file_size: 1,
    }
}

struct W {
    p: Project,
    seq: SequenceId,
    cam: MediaId,
    v: Vec<TrackId>,
    a: Vec<TrackId>,
}

/// 30 fps sequence, one 20 s camera file with picture and one audio stream.
fn world() -> W {
    let mut p = Project::new("review");
    let seq = p.active_sequence.unwrap();
    let cam = p.import_media(r"F:\Space\Razor\TestMedia\core-ops\cam.mov", info(f(600), true, 1), None).unwrap();
    let s = p.sequence(seq).unwrap();
    let v = s.video_tracks.iter().map(|t| t.id).collect();
    let a = s.audio_tracks.iter().map(|t| t.id).collect();
    W { p, seq, cam, v, a }
}

fn valid(p: &Project) {
    if let Err(e) = p.validate() {
        panic!("project invalid:\n{}", e.join("\n"));
    }
}

fn media_time(p: &Project, seq: SequenceId, t: Time) -> Time {
    let g = resolve_frame(p, seq, t).unwrap();
    match &g.layers[0].source {
        LayerSource::Media { time, .. } => *time,
        other => panic!("not media: {other:?}"),
    }
}

fn item(p: &Project, seq: SequenceId, id: ItemId) -> Item {
    p.sequence(seq).unwrap().item(id).unwrap().clone()
}

#[test]
fn reversed_clip_shows_its_own_frames() {
    let mut w = world();
    // Source frames 60..180 at the start of the timeline, reversed.
    let id = w.p.add_clip(w.seq, w.cam, Some(TimeRange::new(f(60), f(180))), f(0), Some(w.v[0]), None, PlaceMode::Overwrite).unwrap()[0];
    w.p.set_speed(w.seq, id, 1.0, true, false).unwrap();
    // First frame out is the last frame of the range, last frame out is the first.
    assert_eq!(media_time(&w.p, w.seq, f(0)).frame(R30), 179);
    assert_eq!(media_time(&w.p, w.seq, f(1)).frame(R30), 178);
    assert_eq!(media_time(&w.p, w.seq, f(119)).frame(R30), 60);
    // Match frame and a freeze agree with what the viewer draws.
    let m = w.p.match_frame(w.seq, id, f(10)).unwrap();
    assert_eq!(m, MatchFrame::Media { media: w.cam, time: media_time(&w.p, w.seq, f(10)) });
    let shown = media_time(&w.p, w.seq, f(30));
    let frozen = w.p.freeze_frame(w.seq, id, f(30), f(15)).unwrap();
    valid(&w.p);
    assert_eq!(item(&w.p, w.seq, frozen).source_in(), Some(shown));
    assert_eq!(media_time(&w.p, w.seq, f(30)), shown);
    assert_eq!(media_time(&w.p, w.seq, f(44)), shown);
    // The clip carries on after the freeze from the next frame down.
    assert_eq!(media_time(&w.p, w.seq, f(45)).frame(R30), shown.frame(R30));
    assert_eq!(media_time(&w.p, w.seq, f(46)).frame(R30), shown.frame(R30) - 1);
}

#[test]
fn reversed_whole_file_never_reads_past_the_end() {
    let mut w = world();
    let id = w.p.add_clip(w.seq, w.cam, None, f(0), Some(w.v[0]), None, PlaceMode::Overwrite).unwrap()[0];
    w.p.set_speed(w.seq, id, 1.0, true, false).unwrap();
    let t = media_time(&w.p, w.seq, f(0));
    assert!(t < f(600), "first frame of a reversed clip asks for {t}, past the 20 s file");
    assert_eq!(t.frame(R30), 599);
    assert_eq!(media_time(&w.p, w.seq, f(599)).frame(R30), 0);
}

#[test]
fn reversed_double_speed_mirrors_forward() {
    let mut w = world();
    let id = w.p.add_clip(w.seq, w.cam, Some(TimeRange::new(f(0), f(120))), f(0), Some(w.v[0]), None, PlaceMode::Overwrite).unwrap()[0];
    w.p.set_speed(w.seq, id, 2.0, false, false).unwrap();
    let fwd: Vec<i64> = (0..60).map(|n| media_time(&w.p, w.seq, f(n)).frame(R30)).collect();
    w.p.set_speed(w.seq, id, 2.0, true, false).unwrap();
    let mut rev: Vec<i64> = (0..60).map(|n| media_time(&w.p, w.seq, f(n)).frame(R30)).collect();
    rev.reverse();
    assert_eq!(fwd, rev);
}

#[test]
fn freeze_frame_keeps_the_right_halves_linked() {
    let mut w = world();
    let ids = w.p.add_clip(w.seq, w.cam, Some(TimeRange::new(f(0), f(300))), f(0), Some(w.v[0]), Some(w.a[0]), PlaceMode::Overwrite).unwrap();
    w.p.freeze_frame(w.seq, ids[0], f(90), f(30)).unwrap();
    valid(&w.p);
    let s = w.p.sequence(w.seq).unwrap();
    let vr = s.track(w.v[0]).unwrap().items.last().unwrap();
    let ar = s.track(w.a[0]).unwrap().items.last().unwrap();
    assert_eq!(vr.start, f(120));
    assert_eq!(ar.start, f(120));
    assert!(vr.link.is_some());
    assert_eq!(vr.link, ar.link, "picture and sound after the freeze are no longer linked");
    // And they aren't linked to the halves before the freeze.
    assert_ne!(vr.link, s.item(ids[0]).unwrap().link);
}

#[test]
fn failed_edit_inside_a_transaction_keeps_the_rest_undoable() {
    let mut w = world();
    let mut h = History::default();
    let before = w.p.clone();
    let (seq, cam, v0) = (w.seq, w.cam, w.v[0]);
    // One Ask AI message: three tool calls, the middle one fails.
    h.begin("ai", &w.p);
    h.apply("add", &mut w.p, |p| p.add_clip(seq, cam, Some(TimeRange::new(f(0), f(100))), f(0), Some(v0), None, PlaceMode::Overwrite)).unwrap();
    let r = h.apply("bad", &mut w.p, |p| {
        p.add_marker(seq, f(10), "half done", MarkerKind::Standard, Label::None)?;
        p.split_track_at(seq, TrackId(999_999), f(50))
    });
    assert!(r.is_err());
    assert!(h.in_transaction(), "a failed call must not close the outer transaction");
    let s = w.p.sequence(seq).unwrap();
    assert_eq!(s.items().count(), 1, "the first call's clip was thrown away with the failed one");
    assert!(s.markers.is_empty(), "the failed call's half-done work stayed");
    h.apply("add 2", &mut w.p, |p| p.add_clip(seq, cam, Some(TimeRange::new(f(0), f(100))), f(100), Some(v0), None, PlaceMode::Overwrite)).unwrap();
    assert!(h.commit(&mut w.p));
    assert_eq!(w.p.sequence(seq).unwrap().items().count(), 2);
    // One undo takes the whole message back.
    assert!(h.undo(&mut w.p));
    let mut now = w.p.clone();
    now.revision = before.revision;
    assert_eq!(now, before);
    assert!(!h.can_undo());
}

#[test]
fn speed_on_a_freeze_frame_keeps_its_length() {
    let mut w = world();
    let id = w.p.add_clip(w.seq, w.cam, Some(TimeRange::new(f(0), f(300))), f(0), Some(w.v[0]), None, PlaceMode::Overwrite).unwrap()[0];
    let frozen = w.p.freeze_frame(w.seq, id, f(90), f(60)).unwrap();
    w.p.set_speed(w.seq, frozen, 1.0, false, false).unwrap();
    valid(&w.p);
    let it = item(&w.p, w.seq, frozen);
    assert_eq!(it.duration, f(60), "the freeze collapsed to {}", it.duration);
    assert_eq!(it.source_in(), Some(f(90)));
}

#[test]
fn speed_on_a_remapped_clip_keeps_the_same_footage() {
    let mut w = world();
    let id = w.p.add_clip(w.seq, w.cam, Some(TimeRange::new(f(0), f(120))), f(0), Some(w.v[0]), None, PlaceMode::Overwrite).unwrap()[0];
    // Remap so the clip plays source 60..120 over its 120 frames (half speed from frame 60).
    w.p.add_remap_key(w.seq, id, f(0)).unwrap();
    w.p.move_remap_key(w.seq, id, 0, None, Some(f(60))).unwrap();
    assert_eq!(media_time(&w.p, w.seq, f(0)).frame(R30), 60);
    w.p.set_speed(w.seq, id, 1.0, false, false).unwrap();
    valid(&w.p);
    let it = item(&w.p, w.seq, id);
    assert_eq!(it.duration, f(60));
    assert_eq!(media_time(&w.p, w.seq, f(0)).frame(R30), 60, "plain speed jumped back to the clip's old in point");
    assert_eq!(media_time(&w.p, w.seq, f(59)).frame(R30), 119);
}

#[test]
fn reverse_cut_short_by_the_next_clip_still_starts_at_the_end() {
    let mut w = world();
    let a = w.p.add_clip(w.seq, w.cam, Some(TimeRange::new(f(0), f(60))), f(0), Some(w.v[0]), None, PlaceMode::Overwrite).unwrap()[0];
    w.p.add_clip(w.seq, w.cam, Some(TimeRange::new(f(300), f(360))), f(60), Some(w.v[0]), None, PlaceMode::Overwrite).unwrap();
    // Half speed reversed wants 120 frames; the next clip leaves room for 60.
    w.p.set_speed(w.seq, a, 0.5, true, false).unwrap();
    valid(&w.p);
    let it = item(&w.p, w.seq, a);
    assert_eq!(it.duration, f(60));
    // It still starts on the last frame of the range, like the uncut reversed clip would.
    assert_eq!(media_time(&w.p, w.seq, f(0)).frame(R30), 59);
}

#[test]
fn frames_round_trip_at_odd_rates() {
    // Screen recordings and phone clips report rates that don't divide flicks.
    for rate in [Rate::new(14_985, 1000), Rate::new(58_300, 1000), Rate::new(119_880, 1000), Rate::new(7, 3)] {
        for n in [0i64, 1, 2, 3, 7, 100, 1001, 86_399, 1_000_000] {
            assert_eq!(Time::from_frames(n, rate).frame(rate), n, "frame {n} at {rate:?}");
            assert_eq!(Time::from_frames(n, rate).floor_frame(rate), Time::from_frames(n, rate));
        }
    }
    for rate in [Rate::FPS_23_976, Rate::FPS_29_97, Rate::FPS_59_94] {
        for n in [0i64, 1, 1000, 86_400 * 60, -1, -5] {
            assert_eq!(Time::from_frames(n, rate).frame(rate), n);
        }
    }
}

#[test]
fn pasting_a_sequence_into_itself_is_refused() {
    let mut w = world();
    w.p.add_clip(w.seq, w.cam, Some(TimeRange::new(f(0), f(100))), f(0), Some(w.v[0]), None, PlaceMode::Overwrite).unwrap();
    // A second sequence that uses the first as a nested clip.
    let settings = w.p.sequence(w.seq).unwrap().settings.clone();
    let outer = w.p.add_sequence("Outer", settings);
    let ov = w.p.sequence(outer).unwrap().video_tracks[0].id;
    let (v, _) = w.p.make_nested_clip(w.seq, None, f(0), true, false).unwrap();
    let nested = w.p.place_item(outer, ov, v.unwrap(), PlaceMode::Overwrite).unwrap();
    valid(&w.p);
    // Copy that nested clip, go back into the first sequence, paste.
    let clip = w.p.copy_items(outer, &[nested]).unwrap();
    let before = w.p.clone();
    let r = w.p.paste_items(w.seq, &clip, f(200), PlaceMode::Overwrite);
    assert!(r.is_err(), "the sequence now contains itself");
    assert!(w.p == before);
    valid(&w.p);
    // One level deeper: a third sequence holding the second can't go into the first either.
    let settings = w.p.sequence(w.seq).unwrap().settings.clone();
    let third = w.p.add_sequence("Third", settings);
    let tv = w.p.sequence(third).unwrap().video_tracks[0].id;
    let (v, _) = w.p.make_nested_clip(outer, None, f(0), true, false).unwrap();
    let deep = w.p.place_item(third, tv, v.unwrap(), PlaceMode::Overwrite).unwrap();
    let clip = w.p.copy_items(third, &[deep]).unwrap();
    assert!(w.p.paste_items(w.seq, &clip, f(200), PlaceMode::Insert).is_err());
}

#[test]
fn a_file_with_no_frame_rate_does_not_crash_frame_math() {
    // What a probe that found no frame rate hands over.
    for fps in [0.0, -1.0, f64::NAN, 0.0001] {
        let rate = Rate::from_f64(fps);
        assert!(rate.num > 0 && rate.den > 0, "{fps} fps became {rate:?}");
    }
    // And a rate of zero typed straight in (an old project file) still does frame math.
    for rate in [Rate::new(0, 1000), Rate::new(30, 0), Rate::new(0, 0)] {
        assert!(rate.frame_duration() > Time::ZERO);
        assert_eq!(Time::from_secs(1.0).frame(rate), 30);
        assert_eq!(Time::from_secs(1.0).frame_round(rate), 30);
        assert_eq!(Time::from_secs(1.01).floor_frame(rate), Time::from_secs(1.0));
        let _ = Time::from_secs(3.0).timecode(rate);
    }
}

#[test]
fn rolling_into_a_multicam_clip_stops_where_it_starts() {
    let mut w = world();
    let cam2 = w.p.import_media(r"F:\Space\Razor\TestMedia\core-ops\cam2.mp4", info(f(600), true, 1), None).unwrap();
    let mc = w.p.create_multicam("Game", vec![(w.cam, Time::ZERO), (cam2, Time::ZERO)]).unwrap();
    let a = w.p.add_clip(w.seq, w.cam, Some(TimeRange::new(f(0), f(100))), f(0), Some(w.v[0]), None, PlaceMode::Overwrite).unwrap()[0];
    let ids = w.p.add_multicam_clip(w.seq, mc, None, f(100), Some(w.v[0]), None, 0, None, PlaceMode::Overwrite).unwrap();
    // Roll the cut 30 frames earlier: the multicam clip has nothing before its start.
    let d = w.p.trim(w.seq, a, Edge::Tail, f(-30), TrimMode::Roll).unwrap();
    valid(&w.p);
    let it = item(&w.p, w.seq, ids[0]);
    assert!(it.source_in().unwrap() >= Time::ZERO, "multicam clip now starts at {} of its source", it.source_in().unwrap());
    assert_eq!(d, Time::ZERO);
}

#[test]
fn stills_grow_earlier_without_breaking_the_project() {
    let mut w = world();
    let logo = w.p.import_media(r"F:\Space\Razor\TestMedia\core-ops\logo.png", info(Time::MAX, true, 0), None).unwrap();
    let a = w.p.add_clip(w.seq, w.cam, Some(TimeRange::new(f(0), f(100))), f(0), Some(w.v[0]), None, PlaceMode::Overwrite).unwrap()[0];
    let still = w.p.add_clip(w.seq, logo, None, f(100), Some(w.v[0]), None, PlaceMode::Overwrite).unwrap()[0];
    // Every way of pulling a still's head earlier: roll, slide of the neighbour, plain trim.
    assert_eq!(w.p.trim(w.seq, a, Edge::Tail, f(-10), TrimMode::Roll).unwrap(), f(-10));
    valid(&w.p);
    assert_eq!(w.p.slide(w.seq, a, f(-10)).unwrap(), Time::ZERO, "nothing before the first clip to slide into");
    let b = w.p.add_clip(w.seq, w.cam, Some(TimeRange::new(f(0), f(50))), f(400), Some(w.v[1]), None, PlaceMode::Overwrite).unwrap()[0];
    let still2 = w.p.add_clip(w.seq, logo, None, f(450), Some(w.v[1]), None, PlaceMode::Overwrite).unwrap()[0];
    assert_eq!(w.p.slide(w.seq, b, f(-20)).unwrap(), f(-20));
    valid(&w.p);
    assert_eq!(w.p.trim(w.seq, still2, Edge::Head, f(-5), TrimMode::Ripple).unwrap(), f(-5));
    valid(&w.p);
    for id in [still, still2] {
        assert_eq!(item(&w.p, w.seq, id).source_in(), Some(Time::ZERO));
    }
}

#[test]
fn fade_on_a_clip_edge_plays_inside_the_clip() {
    let mut w = world();
    // One clip with empty timeline each side, a centred dissolve on its head and its tail.
    w.p.add_clip(w.seq, w.cam, Some(TimeRange::new(f(0), f(100))), f(60), Some(w.v[0]), None, PlaceMode::Overwrite).unwrap();
    w.p.add_transition(w.seq, w.v[0], f(60), "razor.transition.cross_dissolve", f(20), TransitionAlign::Center).unwrap();
    w.p.add_transition(w.seq, w.v[0], f(160), "razor.transition.cross_dissolve", f(20), TransitionAlign::Center).unwrap();
    let progress = |p: &Project, t: Time| {
        let g = resolve_frame(p, w.seq, t).unwrap();
        g.layers.first().map(|l| match &l.source {
            LayerSource::Transition { progress, .. } => *progress,
            _ => -1.0,
        })
    };
    // Nothing shows before the clip starts or after it ends.
    assert_eq!(progress(&w.p, f(55)), None, "the fade in drew the clip before it starts");
    assert_eq!(progress(&w.p, f(165)), None, "the fade out drew the clip after it ends");
    // The fade in runs from the first frame, the fade out ends on the last.
    assert_eq!(progress(&w.p, f(60)), Some(0.0));
    assert_eq!(progress(&w.p, f(70)), Some(0.5));
    assert_eq!(progress(&w.p, f(80)), Some(-1.0));
    assert_eq!(progress(&w.p, f(139)), Some(-1.0));
    assert_eq!(progress(&w.p, f(140)), Some(0.0));
    assert_eq!(progress(&w.p, f(150)), Some(0.5));
    // A real cut keeps its centred dissolve.
    w.p.add_clip(w.seq, w.cam, Some(TimeRange::new(f(200), f(300))), f(160), Some(w.v[0]), None, PlaceMode::Overwrite).unwrap();
    let s = w.p.sequence(w.seq).unwrap();
    let t = s.track(w.v[0]).unwrap();
    let x = t.transitions.iter().find(|x| x.at == f(160)).unwrap();
    assert_eq!(t.transition_range(x), TimeRange::new(f(150), f(170)));
}
