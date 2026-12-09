//! Review pass: every planner fed messy analysis (unsorted and overlapping words, backwards
//! ranges, empty and NaN curves, zero hops, broken beat grids, zeroed options), its plan applied
//! to a real project. Nothing may panic, and a plan that applies must leave a project that
//! passes `Project::validate`. Plus the regressions found on the way.

use razor_core::ops::smart::SmartPlan;
use razor_core::ops::PlaceMode;
use razor_core::*;
use razor_smart::*;

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
    /// Seconds in [lo, hi), to the millisecond.
    fn secs(&mut self, lo: f64, hi: f64) -> Time {
        let ms = (lo * 1000.0) as i64 + self.below(((hi - lo) * 1000.0) as u64) as i64;
        Time::from_millis(ms)
    }
    fn pick<T: Clone>(&mut self, v: &[T]) -> T {
        v[self.below(v.len() as u64) as usize].clone()
    }
}

fn secs(x: f64) -> Time {
    Time::from_secs(x)
}

fn info(len: Time, video: bool, audio: bool) -> MediaInfo {
    MediaInfo {
        kind: if video { MediaKind::Video } else { MediaKind::Audio },
        duration: len,
        video: video.then(|| VideoInfo { width: 1920, height: 1080, rate: Rate::FPS_30, ..Default::default() }),
        audio: if audio { vec![AudioInfo { stream_index: 1, sample_rate: 48_000, channels: 2, codec: "aac".into() }] } else { vec![] },
        container: "mp4".into(),
        creation_time: None,
        timecode: None,
        file_size: 1,
    }
}

struct World {
    p: Project,
    seq: SequenceId,
    v: Vec<TrackId>,
    a: Vec<TrackId>,
    cam: MediaId,
    cam2: MediaId,
    song: MediaId,
    still: MediaId,
    mc_item: ItemId,
}

fn world(r: &mut Lcg) -> World {
    let mut p = Project::new("smart review");
    let seq = p.active_sequence.unwrap();
    let cam = p.import_media(r"F:\Space\Razor\TestMedia\smart\cam.mov", info(secs(60.0), true, true), None).unwrap();
    let cam2 = p.import_media(r"F:\Space\Razor\TestMedia\smart\cam2.mov", info(secs(45.0), true, true), None).unwrap();
    let song = p.import_media(r"F:\Space\Razor\TestMedia\smart\song.mp3", info(secs(180.0), false, true), None).unwrap();
    let still = p.import_media(r"F:\Space\Razor\TestMedia\smart\logo.png", info(Time::MAX, true, false), None).unwrap();
    p.add_track(seq, TrackKind::Video, None).unwrap();
    p.add_track(seq, TrackKind::Audio, None).unwrap();
    let s = p.sequence(seq).unwrap();
    let v: Vec<TrackId> = s.video_tracks.iter().map(|t| t.id).collect();
    let a: Vec<TrackId> = s.audio_tracks.iter().map(|t| t.id).collect();
    p.add_clip(seq, cam, Some(TimeRange::new(secs(10.0), secs(30.0))), Time::ZERO, Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
    p.add_clip(seq, cam, Some(TimeRange::new(secs(35.0), secs(50.0))), secs(20.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
    p.add_clip(seq, cam2, Some(TimeRange::new(secs(5.0), secs(15.0))), secs(38.0), Some(v[0]), Some(a[0]), PlaceMode::Overwrite).unwrap();
    p.add_clip(seq, song, None, secs(1.0), None, Some(a[1]), PlaceMode::Overwrite).unwrap();
    p.add_clip(seq, still, None, secs(3.0), Some(v[1]), None, PlaceMode::Overwrite).unwrap();
    let mc = p.create_multicam("Panel", vec![(cam, Time::ZERO), (cam2, secs(2.0))]).unwrap();
    let mc_item = p.add_multicam_clip(seq, mc, Some(TimeRange::new(secs(4.0), secs(30.0))), secs(50.0), Some(v[2]), None, 0, None, PlaceMode::Overwrite).unwrap()[0];
    // Some clips at odd speeds, so mapping source to timeline gets exercised.
    let first = p.sequence(seq).unwrap().track(v[0]).unwrap().items[1].id;
    match r.below(4) {
        0 => p.set_speed(seq, first, 2.0, false, false).unwrap(),
        1 => p.set_speed(seq, first, 1.0, true, false).unwrap(),
        2 => p.set_speed(seq, first, 0.5, false, false).unwrap(),
        _ => {}
    }
    p.validate().expect("setup is valid");
    World { p, seq, v, a, cam, cam2, song, still, mc_item }
}

fn messy_range(r: &mut Lcg, lo: f64, hi: f64) -> TimeRange {
    let a = r.secs(lo, hi);
    let d = match r.below(6) {
        0 => Time::ZERO,
        1 => -r.secs(0.0, 2.0),
        2 => Time(1),
        _ => r.secs(0.0, 6.0),
    };
    TimeRange::new(a, a + d)
}

fn messy_words(r: &mut Lcg) -> Vec<Word> {
    let texts = ["um", "uh", "like", "so", "hello", "", "  ", "you know", "I", "mean", "Um,", "GOAL!", "right"];
    let n = r.below(40);
    (0..n)
        .map(|_| {
            let range = messy_range(r, -5.0, 70.0);
            let d = (range.end - range.start).min(secs(1.5));
            Word { start: range.start, end: range.start + d, text: r.pick(&texts).to_string() }
        })
        .collect()
}

fn messy_times(r: &mut Lcg, lo: f64, hi: f64, max: u64) -> Vec<Time> {
    let n = r.below(max);
    let mut v: Vec<Time> = (0..n).map(|_| r.secs(lo, hi)).collect();
    if r.chance(30) && !v.is_empty() {
        let d = v[0];
        v.push(d);
    }
    v
}

fn messy_envelope(r: &mut Lcg) -> Option<Envelope> {
    if r.chance(15) {
        return None;
    }
    let hop = match r.below(8) {
        0 => Time::ZERO,
        1 => Time(-1000),
        2 => Time::from_millis(1),
        3 => secs(5.0),
        _ => Time::from_millis(100),
    };
    let n = match r.below(6) {
        0 => 0,
        1 => 1,
        _ => r.below(700) as usize,
    };
    let values = (0..n)
        .map(|_| match r.below(20) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            _ => -60.0 + r.below(600) as f32 / 10.0,
        })
        .collect();
    Some(Envelope { start: r.secs(-3.0, 10.0), hop, values })
}

fn messy_grid(r: &mut Lcg, end: f64) -> BeatGrid {
    let bpm = r.pick(&[0.0, -1.0, f64::NAN, f64::INFINITY, 60.0, 120.0, 173.3, 0.5]);
    match r.below(5) {
        0 => BeatGrid { beats: Vec::new(), downbeats: Vec::new(), bpm, beats_per_bar: r.below(6) as u32 },
        1 => BeatGrid { beats: messy_times(r, -2.0, end, 200), downbeats: messy_times(r, -2.0, end, 40), bpm, beats_per_bar: r.below(6) as u32 },
        2 => BeatGrid { beats: vec![secs(1.0); 5], downbeats: Vec::new(), bpm, beats_per_bar: 4 },
        _ => BeatGrid::steady(r.pick(&[60.0, 97.0, 120.0, 140.0]), r.secs(0.0, 1.0), secs(end), r.below(6) as u32),
    }
}

fn small(r: &mut Lcg) -> Time {
    match r.below(5) {
        0 => Time::ZERO,
        1 => -secs(1.0),
        2 => Time::from_millis(1),
        _ => r.secs(0.0, 3.0),
    }
}

/// Apply in one transaction. A refused plan must leave the project untouched; an accepted one
/// must leave it valid. Returns whether it applied.
fn apply(w: &mut World, plan: &SmartPlan, what: &str, seed: u64, refused: &mut Vec<String>) -> bool {
    let before = w.p.clone();
    let mut h = History::default();
    let seq = w.seq;
    match h.apply(plan.label.clone(), &mut w.p, |p| p.apply_smart_plan(seq, plan)) {
        Ok(_) => {
            if let Err(e) = w.p.validate() {
                panic!("seed {seed}: {what} left an invalid project:\n{}\nplan: {plan:?}", e.join("\n"));
            }
            // Overwriting a hair after a clip starts leaves a sliver; that is sound, just tiny.
            let errs: Vec<String> = w.p.smart_check(seq).into_iter().filter(|e| !e.ends_with(" long")).collect();
            assert!(errs.is_empty(), "seed {seed}: {what}: {errs:?}\nplan: {plan:?}");
            true
        }
        Err(e) => {
            let mut now = w.p.clone();
            now.revision = before.revision;
            assert!(now == before, "seed {seed}: {what} failed ({e}) and left changes behind");
            refused.push(format!("seed {seed} {what}: {e}"));
            false
        }
    }
}

#[test]
fn messy_analysis_never_panics_or_breaks_the_project() {
    let mut refused = Vec::new();
    let mut applied = 0;
    for seed in 0..400u64 {
        let mut r = Lcg(seed * 7919 + 17);
        let mut w = world(&mut r);
        println!("seed {seed}");
        let item_on = |w: &World, t: TrackId, i: usize| {
            let items = &w.p.sequence(w.seq).unwrap().track(t).unwrap().items;
            items.get(i.min(items.len().saturating_sub(1))).cloned()
        };

        // Silence and filler cuts.
        let words = messy_words(&mut r);
        let silences: Vec<TimeRange> = (0..r.below(12)).map(|_| messy_range(&mut r, -5.0, 70.0)).collect();
        let opts = CutOptions {
            cut_silences: r.chance(80),
            min_silence: small(&mut r),
            padding: small(&mut r),
            cut_fillers: r.chance(80),
            weak_pause: small(&mut r),
            filler_reach: small(&mut r),
            min_cut: small(&mut r),
            min_keep: small(&mut r),
            range: if r.chance(50) { Some(messy_range(&mut r, -5.0, 70.0)) } else { None },
            word_gaps_as_silence: r.chance(50),
            ..Default::default()
        };
        let cut = plan_cuts(&silences, &words, &opts);
        for win in cut.remove.windows(2) {
            assert!(win[0].range.end <= win[1].range.start, "seed {seed}: cuts overlap: {:?}", cut.remove);
        }
        if let Some(it) = item_on(&w, w.v[0], r.below(3) as usize) {
            let tracks = if r.chance(50) { vec![] } else { vec![w.v[0], w.a[0]] };
            let plan = cut.to_plan(&it, tracks);
            applied += apply(&mut w, &plan, "cut silences", seed, &mut refused) as u32;
        }

        // Trim to speech, given both the picture and the sound clip of each shot.
        let s = w.p.sequence(w.seq).unwrap().clone();
        let pairs: Vec<(&Item, &[Word])> = s.track(w.v[0]).unwrap().items.iter().chain(s.track(w.a[0]).unwrap().items.iter()).map(|i| (i, words.as_slice())).collect();
        let topts = SpeechTrimOptions { padding: small(&mut r), min_trim: small(&mut r), min_keep: small(&mut r), remove_silent: r.chance(50), ripple: r.chance(50) };
        let plan = trim_to_speech_plan(&pairs, &topts);
        applied += apply(&mut w, &plan, "trim to speech", seed, &mut refused) as u32;

        // Scene splits and gaps.
        if let Some(it) = item_on(&w, w.v[0], r.below(3) as usize) {
            let scenes = messy_times(&mut r, -5.0, 70.0, 30);
            let plan = scene_split_plan(&it, &scenes, small(&mut r));
            applied += apply(&mut w, &plan, "scene split", seed, &mut refused) as u32;
        }
        let gopts = GapOptions { tracks: if r.chance(50) { vec![] } else { vec![w.v[0], w.a[0]] }, min_gap: small(&mut r), leading: r.chance(50) };
        let s = w.p.sequence(w.seq).unwrap().clone();
        let plan = remove_gaps_plan(&s, &gopts);
        applied += apply(&mut w, &plan, "remove gaps", seed, &mut refused) as u32;

        // Snap cuts to a messy grid.
        let grid = messy_grid(&mut r, 80.0);
        let sopts = SnapOptions { tolerance: small(&mut r), min_shot: small(&mut r), prefer_downbeats: r.pick(&[0.0, 0.25, 1.0, -3.0, f32::NAN]), picture_only: false };
        let s = w.p.sequence(w.seq).unwrap().clone();
        let (plan, _) = snap_track(&s, w.v[0], &grid, &sopts);
        let plan = plan;
        applied += apply(&mut w, &plan, "snap to beat", seed, &mut refused) as u32;

        // Remix the song.
        let music = Music {
            duration: r.pick(&[secs(180.0), Time::ZERO, -secs(4.0), secs(0.3), secs(180.0), secs(180.0)]),
            grid: messy_grid(&mut r, 180.0),
            loudness: messy_envelope(&mut r),
            novelty: messy_envelope(&mut r),
            beat_features: (0..r.below(50)).map(|_| (0..r.below(4)).map(|_| r.pick(&[0.0f32, 1.0, f32::NAN, -5.0])).collect()).collect(),
        };
        let ropts = RemixOptions {
            target: r.pick(&[Time::ZERO, -secs(3.0), secs(5.0), secs(34.0), secs(90.0), secs(500.0)]),
            intro_bars: r.below(6) as u32,
            outro_bars: r.below(6) as u32,
            min_segment_bars: r.below(4) as u32,
            phrase_bars: r.below(6) as u32,
            max_jumps: r.below(5) as u32,
            crossfade_beats: r.pick(&[0.0, 0.5, 4.0, -1.0, f64::NAN, 1e9]),
        };
        let rp = remix(&music, &ropts);
        let plan = rp.to_plan(w.a[2], w.song, small(&mut r));
        applied += apply(&mut w, &plan, "remix", seed, &mut refused) as u32;

        // Beat montage.
        let media = [w.cam, w.cam2, w.still];
        let clips: Vec<MontageClip> = (0..r.below(8))
            .map(|_| MontageClip { media: r.pick(&media), source: messy_range(&mut r, 0.0, 39.0), anchor: if r.chance(40) { Some(r.secs(-2.0, 50.0)) } else { None } })
            .collect();
        let mopts = MontageOptions {
            start: small(&mut r),
            end: if r.chance(60) { Some(r.secs(-1.0, 40.0)) } else { None },
            beats_per_shot: r.below(6) as u32,
            energy_aware: r.chance(50),
            min_beats: r.below(4) as u32,
            max_beats: r.below(20) as u32,
            align_to_bars: r.chance(50),
            reuse_long_clips: r.chance(50),
            min_shot: small(&mut r),
            fallback_shot: small(&mut r),
        };
        let energy = messy_envelope(&mut r);
        let mp = assemble_montage(&clips, &messy_grid(&mut r, 60.0), energy.as_ref(), &mopts);
        let plan = mp.to_plan(Some(w.v[1]), if r.chance(50) { Some(w.a[2]) } else { None });
        applied += apply(&mut w, &plan, "montage", seed, &mut refused) as u32;

        // Highlights.
        let sources: Vec<HighlightSource> = (0..r.below(4))
            .map(|_| HighlightSource {
                order: small(&mut r),
                loudness: messy_envelope(&mut r),
                crowd: messy_envelope(&mut r),
                motion: messy_envelope(&mut r),
                scenes: messy_times(&mut r, -5.0, 70.0, 20),
                words: messy_words(&mut r),
                markers: messy_times(&mut r, -5.0, 70.0, 6),
                favorites: (0..r.below(3)).map(|_| messy_range(&mut r, -5.0, 70.0)).collect(),
                rejects: (0..r.below(3)).map(|_| messy_range(&mut r, -5.0, 70.0)).collect(),
                rating: r.pick(&[Rating::None, Rating::Favorite, Rating::Reject]),
                ..HighlightSource::new(r.pick(&[w.cam, w.cam2]), if r.chance(70) { TimeRange::new(Time::ZERO, secs(45.0)) } else { messy_range(&mut r, 0.0, 39.0) })
            })
            .collect();
        let hopts = HighlightOptions {
            target: r.pick(&[Time::ZERO, -secs(1.0), secs(10.0), secs(30.0), secs(600.0)]),
            min_len: small(&mut r),
            max_len: small(&mut r),
            keywords: if r.chance(50) { vec!["goal".into(), "".into()] } else { vec![] },
            hop: r.pick(&[Time::ZERO, Time(-5), Time::from_millis(100), secs(3.0)]),
            min_separation: small(&mut r),
            pre_roll: r.pick(&[0.0, 0.6, 1.0, -2.0, 7.0, f64::NAN]),
            rate: r.pick(&[None, Some(Rate::FPS_29_97), Some(Rate::FPS_23_976), Some(Rate::new(0, 1)), Some(Rate::new(30, 0))]),
            ..Default::default()
        };
        let hp = pick_highlights(&sources, &hopts);
        let plan = hp.to_plan(small(&mut r), Some(w.v[1]), Some(w.a[2]));
        applied += apply(&mut w, &plan, "highlights", seed, &mut refused) as u32;

        // SmartSwitch on the multicam clip.
        let angles: Vec<AngleTrack> = (0..r.below(4))
            .map(|_| AngleTrack { angle: r.below(2) as u32, role: r.pick(&[AngleRole::Speaker, AngleRole::Speaker, AngleRole::Wide, AngleRole::Other]), activity: messy_envelope(&mut r) })
            .collect();
        let wopts = SwitchOptions {
            range: if r.chance(50) { Some(messy_range(&mut r, -5.0, 40.0)) } else { None },
            hop: r.pick(&[Time::ZERO, Time(-5), Time::from_millis(100), secs(3.0)]),
            min_shot: small(&mut r),
            speech_drop_db: r.pick(&[15.0, 0.0, -4.0, f32::NAN]),
            dominance_db: r.pick(&[6.0, 0.0, -4.0, f32::NAN]),
            min_talk: small(&mut r),
            hold_silence: small(&mut r),
            wide_on_silence: r.chance(50),
            wide_on_overlap: r.chance(50),
            start_wide: r.chance(50),
            reactions: r.chance(50),
            reaction_after: small(&mut r),
            reaction_len: small(&mut r),
        };
        let sp = smart_switch(&angles, &wopts);
        if w.p.sequence(w.seq).unwrap().item(w.mc_item).is_some() {
            let plan = sp.to_plan(w.mc_item);
            applied += apply(&mut w, &plan, "smart switch", seed, &mut refused) as u32;
        }
    }
    println!("{applied} plans applied, {} refused", refused.len());
    let mut kinds: std::collections::BTreeMap<String, (usize, String)> = Default::default();
    for line in &refused {
        let what = line.split(": ").next().unwrap_or("").split(' ').skip(2).collect::<Vec<_>>().join(" ");
        let e = kinds.entry(what).or_insert((0, line.clone()));
        e.0 += 1;
    }
    for (k, (n, eg)) in &kinds {
        println!("refused {n} x {k}: e.g. {eg}");
    }
    assert!(applied > 1000, "too few plans applied to mean anything: {applied}");
    // A planner must not hand back a plan the project refuses.
    assert!(refused.is_empty(), "{} plans were refused:\n{}", refused.len(), kinds.values().map(|v| v.1.clone()).collect::<Vec<_>>().join("\n"));
}

#[test]
fn trim_to_speech_trims_a_linked_shot_once() {
    let mut r = Lcg(1);
    let mut w = world(&mut r);
    // A fresh project state without the speed change: use the first shot (source 10..30 at 0).
    let s = w.p.sequence(w.seq).unwrap().clone();
    let (v, a) = (s.track(w.v[0]).unwrap().items[0].clone(), s.track(w.a[0]).unwrap().items[0].clone());
    assert_eq!(v.link, a.link);
    // Speech from 14 s to 20 s of the file.
    let words = vec![Word { start: secs(14.0), end: secs(15.0), text: "hello".into() }, Word { start: secs(19.0), end: secs(20.0), text: "there".into() }];
    // The caller hands over every clip of the shot: picture and sound.
    let pairs: Vec<(&Item, &[Word])> = vec![(&v, words.as_slice()), (&a, words.as_slice())];
    let opts = SpeechTrimOptions { padding: secs(0.5), ripple: false, ..Default::default() };
    let plan = trim_to_speech_plan(&pairs, &opts);
    let mut h = History::default();
    let seq = w.seq;
    h.apply("trim", &mut w.p, |p| p.apply_smart_plan(seq, &plan)).unwrap();
    w.p.validate().unwrap();
    let s = w.p.sequence(w.seq).unwrap();
    for id in [v.id, a.id] {
        let it = s.item(id).unwrap();
        assert_eq!(it.source_in(), Some(secs(13.5)), "{} was trimmed twice", it.name);
        assert_eq!(it.duration, secs(7.0));
    }
}
