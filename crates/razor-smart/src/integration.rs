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

// ---- Chapters, B-roll, J and L cuts, pacing, shot matching, hooks ----

fn sound(p: &Project, seq: SequenceId) {
    if let Err(e) = p.validate() {
        panic!("{e:?}");
    }
    let errs = p.smart_check(seq);
    assert!(errs.is_empty(), "{errs:?}");
}

/// Clips of the given (media, source start, length) laid end to end on V1 and A1.
fn cut_together(p: &mut Project, seq: SequenceId, v1: TrackId, a1: TrackId, clips: &[(MediaId, f64, f64)]) -> Vec<Vec<ItemId>> {
    let mut t = 0.0;
    let mut out = Vec::new();
    for (m, src, len) in clips {
        out.push(p.add_clip(seq, *m, Some(TimeRange::new(secs(*src), secs(src + len))), secs(t), Some(v1), Some(a1), PlaceMode::Overwrite).unwrap());
        t += len;
    }
    out
}

#[test]
fn chapters_become_markers_and_rerun_replaces_them() {
    let (mut p, seq, v1, a1) = project();
    let m = add_media(&mut p, 400.0, true, true);
    p.add_clip(seq, m, None, Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
    p.add_marker(seq, secs(5.0), "todo", MarkerKind::Todo, Label::Red).unwrap();
    let topics: [&[&str]; 3] = [&["goalie", "puck", "rink", "skates"], &["app", "launch", "download", "screen"], &["coffee", "espresso", "beans", "roast"]];
    let mut words = Vec::new();
    let mut t = 0.0;
    for (ti, voc) in topics.iter().enumerate() {
        for i in 0..300 {
            let text = if i % 3 == 0 { voc[i / 3 % voc.len()] } else { ["the", "and", "we"][i % 3] };
            words.push(Word { start: secs(t), end: secs(t + 0.25), text: text.into() });
            t += 0.33;
        }
        if ti < 2 {
            t += 1.5;
        }
    }
    let cp = auto_chapters(&words, &[], &ChapterOptions::default());
    assert_eq!(cp.chapters.len(), 3);
    let rep = apply(&mut p, seq, &cp.to_plan());
    assert_eq!(rep.markers.len(), 3);
    sound(&p, seq);
    let again = apply(&mut p, seq, &cp.to_plan());
    assert_eq!(again.markers.len(), 3);
    let s = p.sequence(seq).unwrap();
    assert_eq!(s.markers.iter().filter(|m| m.kind == MarkerKind::Chapter).count(), 3);
    assert_eq!(s.markers.iter().filter(|m| m.kind == MarkerKind::Todo).count(), 1);
    let first = s.markers.iter().find(|m| m.kind == MarkerKind::Chapter).unwrap();
    assert_eq!((first.time, first.duration), (Time::ZERO, cp.chapters[0].range.duration()));
    sound(&p, seq);
}

#[test]
fn broll_lands_on_v2_without_touching_the_aroll() {
    let (mut p, seq, v1, a1) = project();
    let aroll = add_media(&mut p, 120.0, true, true);
    p.add_clip(seq, aroll, Some(TimeRange::new(Time::ZERO, secs(60.0))), Time::ZERO, Some(v1), Some(a1), PlaceMode::Overwrite).unwrap();
    let v2 = p.add_track(seq, TrackKind::Video, None).unwrap();
    // A title card already on V2 at 0..3.
    p.add_text(seq, v2, Time::ZERO, secs(3.0), "Season recap").unwrap();
    let ice = add_media(&mut p, 30.0, true, true);
    let crowd = add_media(&mut p, 30.0, true, true);
    let text = "welcome back everyone. this year the team spent every morning on the ice working on skating. \
        by march the crowd was louder than ever and the ice felt like home.";
    let mut words = Vec::new();
    let mut t = 0.5;
    for w in text.split_whitespace() {
        words.push(Word { start: secs(t), end: secs(t + 0.3), text: w.into() });
        t += if w.ends_with('.') { 1.0 } else { 0.4 };
    }
    let cues = vec![
        BrollCue { keyword: "ice".into(), candidates: vec![BrollCandidate { media: ice, range: TimeRange::new(secs(2.0), secs(20.0)), best: Some(secs(8.0)), score: 0.8 }] },
        BrollCue { keyword: "crowd".into(), candidates: vec![BrollCandidate { media: crowd, range: TimeRange::new(secs(0.0), secs(12.0)), best: None, score: 0.7 }] },
        BrollCue { keyword: "welcome".into(), candidates: vec![BrollCandidate { media: crowd, range: TimeRange::new(secs(15.0), secs(25.0)), best: None, score: 0.9 }] },
    ];
    let taken = occupied(p.sequence(seq).unwrap(), v2);
    let bp = plan_broll(&words, &cues, &taken, &BrollOptions { max_uses: 2, rate: Some(Rate::FPS_30), ..Default::default() });
    // "welcome" falls under the title card.
    assert!(bp.shots.iter().all(|s| s.keyword != "welcome"), "{bp:#?}");
    assert!(bp.shots.len() >= 2);
    let before_audio = p.sequence(seq).unwrap().audio_tracks.iter().map(|t| t.items.len()).sum::<usize>();
    let rep = apply(&mut p, seq, &bp.to_plan(v2));
    assert_eq!(rep.created.len(), bp.shots.len());
    sound(&p, seq);
    let s = p.sequence(seq).unwrap();
    let v2t = s.track(v2).unwrap();
    assert_eq!(v2t.items.len(), bp.shots.len() + 1);
    assert_eq!(s.audio_tracks.iter().map(|t| t.items.len()).sum::<usize>(), before_audio);
    for (it, sh) in v2t.items.iter().skip(1).zip(&bp.shots) {
        assert_eq!((it.start, it.duration, it.source_in()), (sh.at.start, sh.at.duration(), Some(sh.source.start)));
    }
    assert_eq!(s.video_tracks[0].items.len(), 1);
}

#[test]
fn jl_cuts_roll_only_the_sound() {
    let (mut p, seq, v1, a1) = project();
    let ma = add_media(&mut p, 60.0, true, true);
    let mb = add_media(&mut p, 60.0, true, true);
    let mc = add_media(&mut p, 60.0, true, true);
    // A (20..30), B (40..50), C (10..20): cuts at 10 and 20.
    cut_together(&mut p, seq, v1, a1, &[(ma, 20.0, 10.0), (mb, 40.0, 10.0), (mc, 10.0, 10.0)]);
    let w = |t: &str, a: f64, b: f64| Word { start: secs(a), end: secs(b), text: t.into() };
    let words = std::collections::HashMap::from([
        // A's last word is chopped at source 30.
        (ma, vec![w("we", 28.9, 29.2), w("won", 29.8, 30.25), w("after", 31.5, 31.9)]),
        // B is quiet for its last 2 s; C starts talking 0.3 s in, quiet before: J.
        (mb, vec![w("okay", 43.0, 43.4), w("right", 47.0, 47.6)]),
        (mc, vec![w("so", 10.3, 10.5), w("next", 10.6, 11.0)]),
    ]);
    let jl = suggest_jl(p.sequence(seq).unwrap(), v1, &words, &JlOptions::default());
    let kinds: Vec<(f64, JlKind)> = jl.suggestions.iter().map(|s| (s.cut.secs(), s.kind)).collect();
    assert_eq!(kinds, vec![(10.0, JlKind::L), (20.0, JlKind::J)], "{jl:#?}");
    apply(&mut p, seq, &jl.to_plan());
    sound(&p, seq);
    let s = p.sequence(seq).unwrap();
    let vcuts: Vec<Time> = s.video_tracks[0].items.iter().map(|i| i.start).collect();
    assert_eq!(vcuts, vec![Time::ZERO, secs(10.0), secs(20.0)]);
    let acuts: Vec<Time> = s.audio_tracks[0].items.iter().map(|i| i.start).collect();
    assert_eq!(acuts, vec![Time::ZERO, secs(10.0) + jl.suggestions[0].shift, secs(20.0) + jl.suggestions[1].shift]);
    // The chopped word now plays out: A's sound reads past source 30.25.
    let a = &s.audio_tracks[0].items[0];
    assert!(a.source_in().unwrap() + a.duration >= secs(30.25));
    // Sync inside each clip holds: sound and picture of a clip still map the same source time.
    for (vi, ai) in s.video_tracks[0].items.iter().zip(&s.audio_tracks[0].items) {
        assert_eq!(vi.source_in().unwrap() - vi.start, ai.source_in().unwrap() - ai.start);
    }
}

#[test]
fn tighten_pacing_ripples_every_track() {
    let (mut p, seq, v1, a1) = project();
    let ms: Vec<MediaId> = (0..4).map(|_| add_media(&mut p, 60.0, true, true)).collect();
    cut_together(&mut p, seq, v1, a1, &[(ms[0], 5.0, 3.0), (ms[1], 5.0, 14.0), (ms[2], 5.0, 3.0), (ms[3], 5.0, 4.0)]);
    let rep = analyze_pacing(p.sequence(seq).unwrap(), v1, None, &PacingOptions::default());
    assert_eq!(rep.shots.len(), 4);
    assert_eq!(rep.long_shots, vec![1]);
    let mut o = TightenOptions::new(secs(5.0));
    o.rate = Some(Rate::FPS_24);
    let tp = tighten(&rep, &o);
    apply(&mut p, seq, &tp.to_plan(vec![]));
    sound(&p, seq);
    let s = p.sequence(seq).unwrap();
    assert_eq!(s.duration(), secs(24.0) - tp.removed);
    let after = analyze_pacing(s, v1, None, &PacingOptions::default());
    assert_eq!(after.shots.len(), 4);
    assert!((after.average - secs(5.0)).abs() <= Time::from_millis(42), "{}", after.average);
    for (v, a) in s.video_tracks[0].items.iter().zip(&s.audio_tracks[0].items) {
        assert_eq!((v.start, v.duration), (a.start, a.duration));
    }
}

#[test]
fn shot_match_adds_match_color_to_the_other_camera() {
    let (mut p, seq, v1, a1) = project();
    let ms: Vec<MediaId> = (0..4).map(|_| add_media(&mut p, 30.0, true, true)).collect();
    let ids = cut_together(&mut p, seq, v1, a1, &[(ms[0], 0.0, 4.0), (ms[1], 0.0, 4.0), (ms[2], 0.0, 4.0), (ms[3], 0.0, 4.0)]);
    let vids: Vec<ItemId> = {
        let s = p.sequence(seq).unwrap();
        ids.iter().map(|g| g.iter().copied().find(|id| s.video_tracks[0].items.iter().any(|x| x.id == *id)).unwrap()).collect()
    };
    let vid = |i: usize| vids[i];
    let looks: Vec<ShotLook> = (0..4)
        .map(|i| {
            let warm = i % 2 == 1;
            ShotLook {
                item: vid(i),
                stats: LookStats { mean: if warm { [0.5, 0.015, 0.05] } else { [0.62, 0.0, 0.004] }, std: [0.18, 0.04, 0.04] },
                camera: Some(if warm { "GoPro" } else { "A7S" }.into()),
            }
        })
        .collect();
    let mp = plan_shot_match(&looks, &MatchOptions { hero: Some(vid(0)), ..Default::default() });
    let rep = apply(&mut p, seq, &mp.to_plan());
    assert_eq!(rep.touched, vec![vid(1), vid(3)]);
    // Running it again replaces rather than stacks.
    apply(&mut p, seq, &mp.to_plan());
    sound(&p, seq);
    let s = p.sequence(seq).unwrap();
    let it = s.item(vid(1)).unwrap();
    let fx: Vec<&EffectInstance> = it.effects.iter().filter(|e| e.kind == MATCH_EFFECT).collect();
    assert_eq!(fx.len(), 1);
    let v = |n: &str| fx[0].params[n].value.as_f64().unwrap();
    assert!((v("src_l") - 0.5).abs() < 1e-6 && (v("ref_l") - 0.62).abs() < 1e-6);
    assert!(s.item(vid(0)).unwrap().effects.iter().all(|e| e.kind != MATCH_EFFECT));
}

#[test]
fn hook_moves_to_the_front_and_the_reel_keeps_its_length() {
    let (mut p, seq, v1, a1) = project();
    let ms: Vec<MediaId> = (0..3).map(|_| add_media(&mut p, 60.0, true, true)).collect();
    cut_together(&mut p, seq, v1, a1, &[(ms[0], 10.0, 8.0), (ms[1], 10.0, 8.0), (ms[2], 10.0, 8.0)]);
    let crowd = Envelope::from_fn(TimeRange::new(Time::ZERO, secs(24.0)), Time::from_millis(100), |t| {
        let x = ((t.secs() - 20.0) / 0.7) as f32;
        -35.0 + 30.0 * (-x * x).exp()
    });
    let sig = HookSignals { crowd: Some(crowd), ..Default::default() };
    let hp = find_hook(p.sequence(seq).unwrap(), v1, Some(a1), &sig, &HookOptions { rate: Some(Rate::FPS_30), ..Default::default() });
    let h = hp.hook.clone().unwrap();
    assert_eq!(h.media, ms[2]);
    apply(&mut p, seq, &hp.to_plan(v1));
    sound(&p, seq);
    let s = p.sequence(seq).unwrap();
    assert_eq!(s.duration(), secs(24.0));
    let first = &s.video_tracks[0].items[0];
    assert_eq!((first.start, first.duration, first.source_in()), (Time::ZERO, h.range.duration(), Some(h.source.start)));
    // Then straight back to the opening shot.
    let second = &s.video_tracks[0].items[1];
    assert_eq!((second.start, second.source_in()), (h.range.duration(), Some(secs(10.0))));
    for (v, a) in s.video_tracks[0].items.iter().zip(&s.audio_tracks[0].items) {
        assert_eq!((v.start, v.duration, v.source_in()), (a.start, a.duration, a.source_in()));
    }
    // The moment isn't shown twice.
    let shows = |src: Time| s.video_tracks[0].items.iter().filter(|i| i.media() == Some(h.media) && i.source_in().unwrap() <= src && src < i.source_in().unwrap() + i.duration).count();
    assert_eq!(shows(h.source.start + Time(h.source.duration().0 / 2)), 1);
}
