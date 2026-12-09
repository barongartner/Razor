//! End to end: every algorithm's plan applied to a real project in one transaction, checked
//! with `Project::smart_check`, and undone in one step.

use crate::testutil::*;
use crate::*;
use razor_core::ops::PlaceMode;
use razor_core::*;

#[test]
fn remix_replaces_the_song_on_the_timeline() {
    let (mut p, seq, _, a1) = project();
    let song = add_media(&mut p, 178.0, false, true);
    let ids = p.add_clip(seq, song, None, secs(2.0), None, Some(a1), PlaceMode::Overwrite).unwrap();
    let item = p.sequence(seq).unwrap().item(ids[0]).unwrap().clone();
    let music = Music { duration: secs(178.0), grid: BeatGrid::steady(120.0, Time::ZERO, secs(178.0), 4), ..Default::default() };
    let rp = remix(&music, &RemixOptions::new(secs(34.0)));
    let plan = rp.to_plan_replacing(&item, a1).unwrap();
    let mut h = History::default();
    let rep = h.apply("remix", &mut p, |p| p.apply_smart_plan(seq, &plan)).unwrap();
    assert!(p.smart_check(seq).is_empty(), "{:?}", p.smart_check(seq));
    let t = &p.sequence(seq).unwrap().audio_tracks[0];
    assert_eq!(t.items.len(), rp.segments.len());
    assert_eq!(t.items[0].start, secs(2.0));
    assert_eq!(t.end(), secs(2.0) + rp.duration);
    assert_eq!(t.transitions.len(), rp.segments.len() - 1);
    assert_eq!(rep.created.len(), rp.segments.len());
    // One undo puts the original song back.
    assert!(h.undo(&mut p));
    let t = &p.sequence(seq).unwrap().audio_tracks[0];
    assert_eq!(t.items.len(), 1);
    assert_eq!(t.items[0].id, item.id);
}

#[test]
fn cut_silences_and_fillers_through_a_clip() {
    let (mut p, seq, v1, a1) = project();
    let m = add_media(&mut p, 60.0, true, true);
    let ids = p.add_clip(seq, m, Some(TimeRange::new(secs(10.0), secs(30.0))), Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
    let item = p.sequence(seq).unwrap().item(ids[0]).unwrap().clone();
    let w = |t: &str, a: f64, b: f64| Word { start: secs(a), end: secs(b), text: t.into() };
    let words = vec![w("so", 10.5, 10.7), w("today", 10.75, 11.2), w("um", 12.0, 12.4), w("we", 12.5, 12.7), w("ship", 12.75, 13.2), w("it", 20.0, 20.3)];
    let cut = plan_cuts(&[], &words, &CutOptions { range: Some(TimeRange::new(secs(10.0), secs(30.0))), ..Default::default() });
    assert!(cut.summary.fillers == 1 && cut.summary.cuts >= 3);
    let tracks = vec![v1, a1];
    let plan = cut.to_plan(&item, tracks);
    let rep = apply(&mut p, seq, &plan);
    assert_eq!(rep.removed, cut.summary.removed);
    let s = p.sequence(seq).unwrap();
    assert_eq!(s.duration(), cut.summary.result);
    // Picture and sound still line up piece for piece.
    let (v, a) = (&s.video_tracks[0].items, &s.audio_tracks[0].items);
    assert_eq!(v.len(), a.len());
    for (x, y) in v.iter().zip(a) {
        assert_eq!((x.start, x.duration, x.source_in()), (y.start, y.duration, y.source_in()));
    }
}

#[test]
fn beat_montage_then_snap_lands_on_beats() {
    let (mut p, seq, v1, a1) = project();
    let clips: Vec<MontageClip> = (0..6).map(|_| add_media(&mut p, 20.0, true, true)).map(|m| MontageClip { media: m, source: TimeRange::new(secs(1.0), secs(19.0)), anchor: None }).collect();
    let grid = BeatGrid::steady(120.0, Time::ZERO, secs(60.0), 4);
    let mp = assemble_montage(&clips, &grid, None, &MontageOptions { end: Some(secs(24.0)), energy_aware: false, ..Default::default() });
    apply(&mut p, seq, &mp.to_plan(Some(v1), Some(a1)));
    assert_eq!(p.sequence(seq).unwrap().duration(), secs(24.0));
    // Nudge two cuts off the beat by hand, then snap them back.
    let s = p.sequence(seq).unwrap();
    let a = s.video_tracks[0].items[2].id;
    let b = s.video_tracks[0].items[4].id;
    p.trim(seq, a, ops::Edge::Tail, secs(0.12), ops::TrimMode::Roll).unwrap();
    p.trim(seq, b, ops::Edge::Tail, secs(-0.2), ops::TrimMode::Roll).unwrap();
    let (plan, snaps) = snap_track(p.sequence(seq).unwrap(), v1, &grid, &SnapOptions::default());
    assert_eq!(snaps.iter().filter(|x| x.from != x.to).count(), 2);
    apply(&mut p, seq, &plan);
    let s = p.sequence(seq).unwrap();
    for t in [&s.video_tracks[0], &s.audio_tracks[0]] {
        for it in &t.items {
            assert_eq!(it.start.0 % secs(0.5).0, 0, "{} on {} is off the beat", it.start, t.name);
        }
    }
}

#[test]
fn smart_switch_cuts_the_multicam_item() {
    let (mut p, seq, v1, _) = project();
    let media: Vec<MediaId> = (0..4).map(|_| add_media(&mut p, 60.0, true, true)).collect();
    let mc: MulticamId = p.alloc();
    p.multicams.push(Multicam {
        id: mc,
        name: "panel".into(),
        angles: media.iter().enumerate().map(|(i, m)| Angle { name: format!("cam {}", i + 1), media: *m, offset: Time::ZERO }).collect(),
        duration: secs(60.0),
    });
    let item = Item {
        id: p.alloc(),
        name: "panel".into(),
        start: Time::ZERO,
        duration: secs(40.0),
        kind: ItemKind::Multicam { multicam: mc, source_in: secs(10.0), angle: 0, audio_angle: Some(0) },
        effects: vec![],
        enabled: true,
        link: None,
        group: None,
        label: Label::None,
        markers: vec![],
    };
    let id = p.place_item(seq, v1, item, PlaceMode::Overwrite).unwrap();
    // Person 0 talks 0..25, person 1 talks 25..60 (multicam time); angle 3 is the wide.
    let mic = |who: usize| {
        Envelope::from_fn(TimeRange::new(Time::ZERO, secs(60.0)), Time::from_millis(100), move |t| {
            let talker = if t < secs(25.0) { 0 } else { 1 };
            if talker == who { -20.0 } else { -32.0 }
        })
    };
    let angles = vec![
        AngleTrack { angle: 0, role: AngleRole::Speaker, activity: Some(mic(0)) },
        AngleTrack { angle: 1, role: AngleRole::Speaker, activity: Some(mic(1)) },
        AngleTrack { angle: 3, role: AngleRole::Wide, activity: None },
    ];
    let sp = smart_switch(&angles, &SwitchOptions { reactions: false, start_wide: false, ..Default::default() });
    apply(&mut p, seq, &sp.to_plan(id));
    let s = p.sequence(seq).unwrap();
    let shown: Vec<(f64, u32)> = s.video_tracks[0]
        .items
        .iter()
        .map(|i| (i.start.secs(), if let ItemKind::Multicam { angle, .. } = i.kind { angle } else { 99 }))
        .collect();
    // Item starts at multicam 10, so the switch at multicam 25 lands at timeline 15.
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert_eq!(shown[0].1, 0);
    assert_eq!(shown[1].1, 1);
    assert!((shown[1].0 - 15.0).abs() < 0.25, "{shown:?}");
}

#[test]
fn highlights_reel_assembles() {
    let (mut p, seq, v1, a1) = project();
    let m = add_media(&mut p, 600.0, true, true);
    let mut src = HighlightSource::new(m, TimeRange::new(Time::ZERO, secs(600.0)));
    src.crowd = Some(Envelope::from_fn(TimeRange::new(Time::ZERO, secs(600.0)), Time::from_millis(100), |t| {
        let x = t.secs();
        -40.0 + [120.0, 300.0, 450.0].iter().map(|c| 25.0 * (-(((x - c) / 1.5) as f32).powi(2)).exp()).sum::<f32>()
    }));
    let hp = pick_highlights(&[src], &HighlightOptions { target: secs(9.0), min_len: secs(2.0), max_len: secs(4.0), rate: Some(Rate::FPS_30), ..Default::default() });
    assert_eq!(hp.duration, secs(9.0));
    apply(&mut p, seq, &hp.to_plan(Time::ZERO, Some(v1), Some(a1)));
    let s = p.sequence(seq).unwrap();
    assert_eq!(s.duration(), secs(9.0));
    assert_eq!(s.video_tracks[0].items.len(), hp.picks.len());
}

#[test]
fn cleanup_after_a_rough_assembly() {
    let (mut p, seq, v1, a1) = project();
    let m = add_media(&mut p, 120.0, true, true);
    // A rendered video dropped in with a gap before it.
    let ids = p.add_clip(seq, m, Some(TimeRange::new(Time::ZERO, secs(30.0))), secs(3.0), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
    let mut plan = remove_gaps_plan(p.sequence(seq).unwrap(), &GapOptions::default());
    apply(&mut p, seq, &plan);
    let item = p.sequence(seq).unwrap().item(ids[0]).unwrap().clone();
    assert_eq!(item.start, Time::ZERO);
    plan = scene_split_plan(&item, &[secs(10.0), secs(20.0)], secs(0.5));
    apply(&mut p, seq, &plan);
    let s = p.sequence(seq).unwrap();
    let shots: Vec<Item> = s.video_tracks[0].items.clone();
    assert_eq!(shots.len(), 3);
    // Speech only in the middle of each shot.
    let words: Vec<Word> = [2.0, 13.0, 24.0].iter().map(|t| Word { start: secs(*t), end: secs(t + 4.0), text: "talk".into() }).collect();
    let pairs: Vec<(&Item, &[Word])> = shots.iter().map(|i| (i, &words[..])).collect();
    plan = trim_to_speech_plan(&pairs, &SpeechTrimOptions::default());
    apply(&mut p, seq, &plan);
    let s = p.sequence(seq).unwrap();
    for t in [&s.video_tracks[0], &s.audio_tracks[0]] {
        let lens: Vec<Time> = t.items.iter().map(|i| i.duration).collect();
        assert_eq!(lens, vec![secs(4.5); 3], "{}", t.name);
        for w in t.items.windows(2) {
            assert_eq!(w[0].end(), w[1].start);
        }
    }
}
