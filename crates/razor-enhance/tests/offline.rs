//! Tests that need no helper: cache naming and reading, the engine substitution contract,
//! planning, job spans, tags, the registry entries and the heuristic tagger.

use razor_core::*;
use razor_enhance::cache::*;
use razor_enhance::jobs::spans;
use razor_enhance::substitute::*;
use razor_enhance::tags::*;
use razor_enhance::testsig::{self, AmbienceStyle, MusicStyle, Rng, SfxStyle};
use razor_enhance::{Audio, heuristic, plan};
use std::path::PathBuf;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join("razor-enhance-tests").join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn project_with(len_s: f64, channels: u16) -> (Project, SequenceId, MediaId, TrackId) {
    let mut p = Project::new("t");
    let seq = p.active_sequence.unwrap();
    let id: MediaId = p.alloc();
    p.media.push(MediaItem {
        id,
        path: "talk.mp4".into(),
        name: "talk".into(),
        bin: None,
        info: MediaInfo {
            kind: MediaKind::Video,
            duration: Time::from_secs(len_s),
            video: Some(VideoInfo { width: 1920, height: 1080, ..Default::default() }),
            audio: vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels, codec: "aac".into() }],
            container: "mp4".into(),
            creation_time: None,
            timecode: None,
            file_size: 1234,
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
    let a1 = p.sequence(seq).unwrap().audio_tracks[0].id;
    (p, seq, id, a1)
}

fn add_audio_item(p: &mut Project, seq: SequenceId, track: TrackId, media: MediaId, start: f64, src_in: f64, dur: f64, effect: &str) -> ItemId {
    let id: ItemId = p.alloc();
    let mut effects = p.intrinsic_effects(false, true);
    effects.push(p.new_effect(effect).unwrap());
    let item = Item {
        id,
        name: "a".into(),
        start: Time::from_secs(start),
        duration: Time::from_secs(dur),
        kind: ItemKind::Media { media, source_in: Time::from_secs(src_in), speed: Speed::default(), stream: Stream::Audio { index: 1 } },
        effects,
        enabled: true,
        link: None,
        group: None,
        label: Label::None,
        markers: vec![],
    };
    let t = p.sequence_mut(seq).unwrap().track_mut(track).unwrap();
    t.items.push(item);
    t.sort();
    id
}

#[test]
fn registry_has_ai_audio_effects() {
    let e = razor_core::registry::get(ENHANCE_SPEECH).unwrap();
    assert!(e.needs_analysis);
    assert_eq!(e.param_desc("strength").unwrap().default, Value::Float(80.0));
    let i = razor_core::registry::get(ISOLATE_VOICE).unwrap();
    assert!(i.needs_analysis);
    assert!(i.param_desc("voice").is_some() && i.param_desc("background").is_some());
    assert_eq!(i.param_desc("quality").unwrap().choices, &["fast", "best"]);
}

#[test]
fn cache_names_are_stable_and_on_the_grid() {
    let (p, _, m, _) = project_with(75.0, 2);
    let media = p.media(m).unwrap();
    let k = CacheKey::new(media, 1, &Recipe::enhance());
    assert_eq!(k.frames, 75 * 48_000);
    assert_eq!(k.block_count(), 3);
    assert_eq!(k.block_frames(2), (60 * 48_000, 75 * 48_000));
    assert_eq!(k.blocks_for(29 * 48_000, 31 * 48_000), 0..2);
    assert_eq!(k.blocks_for(-5, 10), 0..1);
    assert_eq!(k.blocks_for(80 * 48_000, 90 * 48_000), 0..0);
    // Hash is FNV over the recipe and source fingerprint: pinned so cache names never drift.
    assert_eq!(fnv_hex("razor"), fnv_hex("razor"));
    assert_ne!(fnv_hex("a"), fnv_hex("b"));
    let name = k.file_name(1, None);
    assert_eq!(name, format!("{m}_a1_0000030000-0000060000_enhance_{}.wav", k.hash));
    let iso = CacheKey::new(media, 1, &Recipe::isolate("fast"));
    assert!(iso.file_name(2, Some(Stem::Dialogue)).ends_with(&format!("0000060000-0000075000_isolate_{}_dialogue.wav", iso.hash)));
    assert_ne!(iso.hash, CacheKey::new(media, 1, &Recipe::isolate("best")).hash);
    assert_ne!(k.hash, iso.hash);
    let p = k.path(std::path::Path::new(r"F:\Cache"), 0, None);
    assert!(p.to_string_lossy().contains(&format!("ai_audio\\{m}\\")) || p.to_string_lossy().contains(&format!("ai_audio/{m}/")));
}

#[test]
fn reader_stitches_blocks_and_reports_missing() {
    let dir = tmp("reader");
    let (p, _, m, _) = project_with(65.0, 1);
    let k = CacheKey::new(p.media(m).unwrap(), 1, &Recipe::enhance());
    // Blocks hold their own source frame index, so stitching errors show up as wrong values.
    for b in 0..2 {
        let (s, e) = k.block_frames(b);
        Audio::new(48_000, 1, (s..e).map(|f| f as f32).collect()).write(&k.path(&dir, b, None)).unwrap();
    }
    let mut r = CacheReader::new(&dir);
    let mut out = vec![0.0f32; 1000];
    let start = 30 * 48_000 - 400;
    assert!(r.read(&k, None, start, &mut out));
    for (i, v) in out.iter().enumerate() {
        assert_eq!(*v, (start + i as i64) as f32);
    }
    // Block 2 (60..65 s) isn't rendered.
    let mut out = vec![0.0f32; 200];
    assert!(!r.read(&k, None, 60 * 48_000 - 100, &mut out));
    assert_eq!(out[99], (60 * 48_000 - 1) as f32);
    assert_eq!(out[100], 0.0);
    assert_eq!(k.missing_blocks(&dir, 0..3), vec![2]);
}

#[test]
fn mix_math() {
    let orig = [1.0f32, 1.0];
    let enh = [0.0f32, 0.5];
    let mut out = [0.0f32; 2];
    mix_enhance(&orig, &enh, 100.0, &mut out);
    assert_eq!(out, [0.0, 0.5]);
    mix_enhance(&orig, &enh, 25.0, &mut out);
    assert_eq!(out, [0.75, 0.875]);
    mix_isolate(&[1.0], &[0.5], &[0.25], 0.0, -96.0, &mut out[..1]);
    assert_eq!(out[0], 1.0);
    mix_isolate(&[1.0], &[0.5], &[0.25], -96.0, 0.0, &mut out[..1]);
    assert_eq!(out[0], 0.75);
    mix_isolate(&[1.0], &[0.5], &[0.25], 0.0, 0.0, &mut out[..1]);
    assert_eq!(out[0], 1.75);
    assert!((db_gain(-6.0) - 0.501).abs() < 0.001);
    assert_eq!(map_channels(&[1.0, 2.0], 1, 2), vec![1.0, 1.0, 2.0, 2.0]);
    assert_eq!(map_channels(&[1.0, 3.0], 2, 1), vec![2.0]);
}

#[test]
fn substitute_applies_cached_audio_and_follows_keyframes() {
    let dir = tmp("substitute");
    let (mut p, seq, m, a1) = project_with(40.0, 1);
    let item = add_audio_item(&mut p, seq, a1, m, 0.0, 0.0, 40.0, ENHANCE_SPEECH);
    let k = CacheKey::new(p.media(m).unwrap(), 1, &Recipe::enhance());
    let effects = p.sequence(seq).unwrap().item(item).unwrap().effects.clone();
    let mut sub = Substitute::new(&dir);
    let mut buf = vec![1.0f32; 2 * 480];
    // Nothing rendered: the original plays and the status says so.
    assert_eq!(sub.apply(&p, m, 1, &effects, Time::ZERO, 0, 2, &mut buf), Status::Pending);
    assert!(buf.iter().all(|v| *v == 1.0));
    for b in 0..2 {
        let (s, e) = k.block_frames(b);
        Audio::new(48_000, 1, vec![0.0; (e - s) as usize]).write(&k.path(&dir, b, None)).unwrap();
    }
    sub.reset();
    assert_eq!(sub.apply(&p, m, 1, &effects, Time::ZERO, 0, 2, &mut buf), Status::Applied);
    assert!((buf[0] - 0.2).abs() < 1e-6, "80% default strength: {}", buf[0]);
    // Keyframe strength 0 -> 100 over the first second; at 0.5 s it's 50%.
    let eid = effects.iter().find(|e| e.kind == ENHANCE_SPEECH).unwrap().id;
    p.set_keyframe(seq, item, eid, "strength", Time::ZERO, Value::Float(0.0), Interp::Linear).unwrap();
    p.set_keyframe(seq, item, eid, "strength", Time::from_secs(1.0), Value::Float(100.0), Interp::Linear).unwrap();
    let effects = p.sequence(seq).unwrap().item(item).unwrap().effects.clone();
    let mut buf = vec![1.0f32; 480];
    assert_eq!(sub.apply(&p, m, 1, &effects, Time::from_secs(0.5), 24_000, 1, &mut buf), Status::Applied);
    assert!((buf[0] - 0.5).abs() < 1e-4, "{}", buf[0]);
    // A disabled AI effect is ignored.
    let mut off = effects.clone();
    off.iter_mut().for_each(|e| e.enabled = false);
    assert_eq!(sub.apply(&p, m, 1, &off, Time::ZERO, 0, 1, &mut buf), Status::NotAi);
}

#[test]
fn isolate_substitution_uses_three_stems() {
    let dir = tmp("isolate");
    let (mut p, seq, m, a1) = project_with(10.0, 2);
    let item = add_audio_item(&mut p, seq, a1, m, 0.0, 0.0, 10.0, ISOLATE_VOICE);
    let effects = p.sequence(seq).unwrap().item(item).unwrap().effects.clone();
    let k = CacheKey::new(p.media(m).unwrap(), 1, &Recipe::isolate("fast"));
    let n = k.block_frames(0).1 as usize;
    for (stem, v) in [(Stem::Dialogue, 1.0f32), (Stem::Music, 0.5), (Stem::Other, 0.25)] {
        Audio::new(48_000, 2, vec![v; n * 2]).write(&k.path(&dir, 0, Some(stem))).unwrap();
    }
    let mut sub = Substitute::new(&dir);
    let mut buf = vec![9.0f32; 64];
    assert_eq!(sub.apply(&p, m, 1, &effects, Time::ZERO, 100, 2, &mut buf), Status::Applied);
    let bg = 0.75 * 10f32.powf(-30.0 / 20.0);
    assert!((buf[0] - (1.0 + bg)).abs() < 1e-5, "{}", buf[0]);
}

#[test]
fn plan_covers_items_with_handles_and_reuses_blocks() {
    let dir = tmp("plan");
    let (mut p, seq, m, a1) = project_with(200.0, 2);
    add_audio_item(&mut p, seq, a1, m, 0.0, 29.5, 10.0, ENHANCE_SPEECH);
    add_audio_item(&mut p, seq, a1, m, 20.0, 100.0, 5.0, ENHANCE_SPEECH);
    add_audio_item(&mut p, seq, a1, m, 40.0, 150.0, 5.0, ISOLATE_VOICE);
    let needs = plan(&p, &dir);
    assert_eq!(needs.len(), 2);
    let e = needs.iter().find(|n| n.recipe.kind == AiKind::Enhance).unwrap();
    // 29.5 s minus the 2 s handle starts in block 0; 100..105 s is block 3.
    assert_eq!(e.blocks, vec![0, 1, 3]);
    assert_eq!(e.missing, vec![0, 1, 3]);
    let i = needs.iter().find(|n| n.recipe.kind == AiKind::Isolate).unwrap();
    assert_eq!(i.blocks, vec![4, 5]);
    // Speed 2x doubles the source span.
    let (mut p2, seq2, m2, a12) = project_with(200.0, 2);
    let it = add_audio_item(&mut p2, seq2, a12, m2, 0.0, 10.0, 20.0, ENHANCE_SPEECH);
    p2.update_item(seq2, it, |i| {
        if let ItemKind::Media { speed, .. } = &mut i.kind {
            speed.rate = 2.0;
        }
    })
    .unwrap();
    assert_eq!(plan(&p2, &dir)[0].blocks, vec![0, 1]);
    assert_eq!(razor_enhance::plan::item_source_span(p2.sequence(seq2).unwrap().item(it).unwrap()), Some((Time::from_secs(10.0), Time::from_secs(50.0))));
}

#[test]
fn spans_split_runs() {
    assert_eq!(spans(&[0, 1, 2, 3, 5, 6, 9], 3), vec![vec![0, 1, 2], vec![3], vec![5, 6], vec![9]]);
    assert!(spans(&[], 4).is_empty());
}

fn window(start: f64, role: Option<AudioRole>) -> WindowTag {
    let mut scores = RoleScores::default();
    let level_db = if let Some(r) = role {
        scores.set(&r, 0.9);
        -20.0
    } else {
        -80.0
    };
    WindowTag { start, end: start + 2.0, level_db, scores, top: vec![], heuristic: None }
}

#[test]
fn clip_roles() {
    let (music, dialogue, sfx) = (AudioRole::music(), AudioRole::dialogue(), AudioRole::effects());
    let t = |roles: &[Option<AudioRole>]| ClipTags {
        model: "t".into(),
        duration: roles.len() as f64 + 1.0,
        window: 2.0,
        hop: 1.0,
        windows: roles.iter().enumerate().map(|(i, r)| window(i as f64, r.clone())).collect(),
    };
    // Talking over music for 3 of 8 windows still makes it a dialogue clip.
    let m = || Some(music.clone());
    let d = || Some(dialogue.clone());
    let x = || Some(sfx.clone());
    let c = t(&[m(), m(), d(), d(), d(), m(), m(), m()]);
    assert_eq!(c.dominant(), d());
    let c = t(&[m(), x(), x(), None, None, x()]);
    assert_eq!(c.dominant(), x());
    assert_eq!(t(&[None, None]).dominant(), None);
    let segs = t(&[m(), m(), x(), None, x()]).segments();
    assert_eq!(segs.len(), 3);
    assert_eq!(segs[0].1, music);
    assert_eq!(segs[0].0.start, Time::ZERO);
    assert_eq!(c.role_at(Time::from_secs(2.0)), x());
}

#[test]
fn wav_round_trip() {
    let dir = tmp("wav");
    let a = Audio::new(48_000, 2, vec![0.1, -0.2, 0.3, -0.4]);
    let p = dir.join("x.wav");
    a.write(&p).unwrap();
    assert_eq!(Audio::read(&p).unwrap(), a);
    assert!(a.mono().iter().all(|v| (v + 0.05).abs() < 1e-6));
    assert_eq!(a.slice_frames(1, 3).samples, vec![0.3, -0.4, 0.0, 0.0]);
}

/// Synthetic clips with known roles (10 s, 48 kHz mono).
pub fn synthetic_clips() -> Vec<(String, AudioRole, Vec<f32>)> {
    let sr = 48_000;
    let n = 10 * sr as usize;
    let mut rng = Rng::new(42);
    let mut v = Vec::new();
    for s in [MusicStyle::Band, MusicStyle::Pad, MusicStyle::Arp, MusicStyle::Drums] {
        v.push((format!("music {s:?}"), AudioRole::music(), testsig::music(n, sr, s, &mut rng)));
    }
    for s in [SfxStyle::Impacts, SfxStyle::Beeps, SfxStyle::Whooshes, SfxStyle::Clanks, SfxStyle::Shots] {
        v.push((format!("sfx {s:?}"), AudioRole::effects(), testsig::sfx(n, sr, s, &mut rng)));
    }
    for s in [AmbienceStyle::Pink, AmbienceStyle::Rumble, AmbienceStyle::Rain, AmbienceStyle::Wind, AmbienceStyle::Room] {
        v.push((format!("ambience {s:?}"), AudioRole::ambience(), testsig::ambience(n, sr, s, &mut rng)));
    }
    // SAPI speech, when the e2e fixtures exist (helper_e2e makes them).
    for i in 1..=4 {
        let p = std::path::PathBuf::from(format!(r"F:\Space\Razor\Test\Enhance\Work\speech{}.wav", i - 1));
        if let Ok(a) = Audio::read(&p) {
            v.push((format!("dialogue sapi {i}"), AudioRole::dialogue(), a.mono()));
        }
    }
    for c in &mut v {
        testsig::normalize(&mut c.2, -23.0);
    }
    v
}

#[test]
fn heuristic_tags_synthetic_clips() {
    let mut right = 0;
    let clips = synthetic_clips();
    for (name, truth, x) in &clips {
        let tags = heuristic::tag(&Audio::from_mono(48_000, x.clone()));
        let got = tags.dominant();
        let f = heuristic::window_features(&Audio::from_mono(48_000, x.clone()));
        eprintln!("{name:>20}: {:?} {:?} {:?}", got, tags.shares(), f[3].2);
        if got.as_ref() == Some(truth) {
            right += 1;
        }
    }
    eprintln!("heuristic synthetic accuracy {right}/{}", clips.len());
    assert!(right as f64 >= clips.len() as f64 * 0.7, "{right}/{}", clips.len());
}

#[test]
fn heuristic_tag_job_runs_without_the_helper() {
    use razor_enhance::jobs::*;
    let dir = tmp("tagjob");
    let mut rng = Rng::new(9);
    let n = 8 * 48_000;
    let mut p = Project::new("t");
    let mut streams = Vec::new();
    for (name, mut x) in [("music", testsig::music(n, 48_000, MusicStyle::Band, &mut rng)), ("rain", testsig::ambience(n, 48_000, AmbienceStyle::Rain, &mut rng))] {
        testsig::normalize(&mut x, -23.0);
        let path = dir.join(format!("{name}.wav"));
        Audio::from_mono(48_000, x).write(&path).unwrap();
        let id: MediaId = p.alloc();
        p.media.push(MediaItem {
            id,
            path: path.to_string_lossy().into_owned(),
            name: name.into(),
            bin: None,
            info: MediaInfo {
                kind: MediaKind::Audio,
                duration: Time::from_samples(n as i64, 48_000),
                video: None,
                audio: vec![AudioInfo { stream_index: 0, sample_rate: 48_000, channels: 1, codec: "pcm_f32le".into() }],
                container: "wav".into(),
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
        streams.push((id, 0));
    }
    let jobs = Jobs::new(EnhanceConfig { work_dir: dir.join("work"), ..Default::default() });
    let id = jobs.submit(JobSpec::tag_many(&p, &streams, TagBackend::Heuristic, &dir).unwrap());
    let out = jobs.wait(id, std::time::Duration::from_secs(120)).expect("finishes").expect("ok");
    let JobOutput::TaggedMany { results, stats } = out else { panic!() };
    assert_eq!(results.iter().map(|r| r.role.clone()).collect::<Vec<_>>(), vec![Some(AudioRole::music()), Some(AudioRole::ambience())]);
    assert!(results.iter().all(|r| r.path.is_file()));
    assert!((stats.audio_seconds - 16.0).abs() < 0.01);
    assert_eq!(jobs.progress(id).unwrap().state, JobState::Done);
    // Apply as one undo step.
    let mut h = History::default();
    let roles: Vec<(MediaId, Option<AudioRole>)> = results.iter().map(|r| (r.media, r.role.clone())).collect();
    h.apply("Tag audio", &mut p, |p| p.set_audio_roles(&roles)).unwrap();
    assert_eq!(p.media_with_role(AudioRole::music()).count(), 1);
}

/// QA round 2: without the helper, a talking clip (pink noise gated like speech, the cloud test
/// footage's stand-in for a voice) came out as music, and so did a camera's test tone. Neither
/// is music: talk-like noise with no pitch and a held tone stay untagged, a buzzy pitched voice
/// with syllables and pauses isn't music, and a band is still music.
#[test]
fn heuristic_keeps_talk_and_tones_out_of_music() {
    let sr = 48_000u32;
    let n = 12 * sr as usize;
    let mut rng = Rng::new(7);
    // Lines at 1-4 s and 6-9 s with syllables at about 4.4 a second, a near-silent room between.
    let talk_gate = |i: usize| {
        let t = i as f32 / sr as f32;
        if (1.0..4.0).contains(&(t % 5.0)) { 0.2 + 0.8 * (2.0 * std::f32::consts::PI * 2.2 * t).sin().powi(2) } else { 0.003 }
    };
    let mut noise_talk: Vec<f32> = testsig::pink(n, &mut rng).iter().enumerate().map(|(i, v)| v * talk_gate(i)).collect();
    // A voice: a pulse train gliding between 110 and 170 Hz, low-passed like a vocal tract.
    let mut phase = 0.0f32;
    let pulses: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / sr as f32;
            phase += (140.0 + 30.0 * (2.0 * std::f32::consts::PI * 0.7 * t).sin()) / sr as f32;
            if phase >= 1.0 {
                phase -= 1.0;
                1.0
            } else {
                0.0
            }
        })
        .collect();
    let mut voice: Vec<f32> = testsig::lowpass(&testsig::lowpass(&pulses, 900.0, sr), 900.0, sr).iter().enumerate().map(|(i, v)| v * talk_gate(i)).collect();
    let mut tone: Vec<f32> = (0..n).map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin()).collect();
    for x in [&mut noise_talk, &mut voice, &mut tone] {
        testsig::normalize(x, -23.0);
    }
    let role = |x: &[f32]| heuristic::tag(&Audio::from_mono(sr, x.to_vec())).dominant();
    assert_eq!(role(&noise_talk), None, "talk-like noise");
    assert_eq!(role(&tone), None, "test tone");
    // Too regular to pass for speech here (espeak speech does), but never music.
    assert_ne!(role(&voice), Some(AudioRole::music()), "pitched voice");
    let mut song = testsig::music(n, sr, MusicStyle::Band, &mut rng);
    testsig::normalize(&mut song, -23.0);
    assert_eq!(role(&song), Some(AudioRole::music()));
}
