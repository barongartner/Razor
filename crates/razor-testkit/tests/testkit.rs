//! The testkit's own tests: the manifest matches the spec, truth parses and is self-consistent,
//! every demo project is a valid, saveable project, the bench maths is right, and (when the
//! library is on this machine) the files are really there.

use razor_core::*;
use razor_testkit::bench::{self, Bench, FrameTimes, Metric, Report, Stats, Target};
use razor_testkit::demo::{LONG_ITEMS, LONG_SECONDS};
use razor_testkit::{DemoKind, demo, id, library, manifest, require_media, spec, truth};
use std::collections::BTreeSet;

#[test]
fn manifest_covers_every_spec() {
    let m = manifest();
    let ids: BTreeSet<&str> = m.assets.iter().map(|a| a.id.as_str()).collect();
    for s in spec::specs() {
        assert!(ids.contains(s.id), "{} missing from the manifest", s.id);
        let a = m.get(s.id).unwrap();
        assert_eq!(a.file, s.file);
        let mut errs = Vec::new();
        spec::check(&s.expected, &serde_json::to_value(a).unwrap(), "", &mut errs);
        assert!(errs.is_empty(), "{}: {errs:?}", s.id);
    }
    assert_eq!(ids.len(), spec::specs().len());
    assert!(m.total_bytes < 5_000_000_000, "library must stay under about 5 GB");
}

#[test]
fn manifest_media_info_is_sane() {
    for a in &manifest().assets {
        let mi = &a.media_info;
        assert_eq!(mi.kind, a.kind, "{}", a.id);
        match a.kind {
            MediaKind::Image => assert_eq!(mi.duration, Time::MAX, "{}", a.id),
            _ => assert!((mi.duration.secs() - a.duration).abs() < 0.01, "{}", a.id),
        }
        if let (Some(v), Some(f)) = (&mi.video, &a.video) {
            // Sample aspect ratio and rotation both applied, as ffprobe measured.
            assert_eq!(mi.display_size(), Some((f.display_width, f.display_height)), "{}", a.id);
            assert_eq!(v.vfr, f.vfr, "{}", a.id);
        }
    }
    let hdv = razor_testkit::asset(id::HDV_ANAMORPHIC).unwrap();
    assert_eq!(hdv.media_info.video.as_ref().unwrap().sar, Sar::new(4, 3));
    assert_eq!(hdv.media_info.display_size(), Some((1920, 1080)));
    let vfr = razor_testkit::asset(id::PHONE_VFR).unwrap().media_info.video.clone().unwrap();
    assert!(vfr.vfr && vfr.avg_fps > 30.0 && vfr.avg_fps < 60.0 && vfr.max_fps == 60.0, "{vfr:?}");
    let hevc = razor_testkit::asset(id::IPHONE_HEVC_4K_VERTICAL).unwrap();
    assert_eq!(hevc.media_info.display_size(), Some((2160, 3840)));
    assert_eq!(hevc.media_info.video.as_ref().unwrap().rotation, 90);
    let ntsc = razor_testkit::asset(id::BROADCAST_2997_DF).unwrap();
    assert_eq!(ntsc.media_info.video.as_ref().unwrap().rate, Rate::FPS_29_97);
    assert_eq!(ntsc.media_info.timecode.as_deref(), Some("00:00:58;00"));
    let film = razor_testkit::asset(id::FILM_23976_TC).unwrap();
    assert_eq!(film.media_info.video.as_ref().unwrap().rate, Rate::FPS_23_976);
    let photo = razor_testkit::asset(id::PHOTO_EXIF_ROTATED).unwrap();
    assert_eq!(photo.media_info.display_size(), Some((3024, 4032)));
    assert!(razor_testkit::asset(id::ALPHA_VP9_WEBM).unwrap().media_info.video.as_ref().unwrap().has_alpha);
    assert_eq!(razor_testkit::asset(id::TWO_AUDIO_STREAMS).unwrap().media_info.audio.len(), 2);
    assert!(razor_testkit::asset(id::SCENE_CUTS).unwrap().media_info.audio.is_empty());
}

#[test]
fn truth_is_consistent() {
    let s = truth::scene_cuts();
    assert_eq!(s.hard_cuts_frames, vec![60, 105, 180, 195, 300, 401, 510]);
    for (f, t) in s.hard_cuts_frames.iter().zip(&s.hard_cuts_seconds) {
        assert!((*f as f64 / 30.0 - t).abs() < 1e-3);
    }

    for (b, bpm) in [(truth::music_120(), 120.0), (truth::music_128(), 128.0)] {
        assert_eq!(b.bpm, bpm);
        assert_eq!(b.beat_times.len(), b.beats);
        assert!((b.beat_seconds - 60.0 / bpm).abs() < 1e-9);
        for w in b.beat_times.windows(2) {
            assert!((w[1] - w[0] - b.beat_seconds).abs() < 1e-5);
        }
        assert_eq!(b.downbeats.len(), b.bars);
    }

    let th = truth::talking_head();
    let tr = truth::talking_head_transcript();
    assert_eq!(th.word_count, tr.words().count());
    assert!(th.fillers.len() >= 5, "fillers: {:?}", th.fillers);
    assert!(th.silences_over_1s.len() >= 5, "dead air: {:?}", th.silences_over_1s);
    assert!(th.silences_over_1s.iter().any(|g| g.seconds > 4.0), "the 4 s pause is there");
    let words: Vec<_> = tr.words().collect();
    for w in words.windows(2) {
        assert!(w[0].start <= w[0].end && w[0].end <= w[1].start + 1e-6, "words in order: {:?}", (w[0], w[1]));
    }
    for f in &th.fillers {
        assert!(words.iter().any(|w| (w.start - f.start).abs() < 1e-6 && w.text == f.text));
    }
    assert!(tr.text().contains("Um, where was I."));

    let mc = truth::multicam();
    assert_eq!(mc.angles.len(), 4);
    let starts: Vec<f64> = mc.angles.iter().map(|a| a.event_start).collect();
    assert_eq!(starts, vec![0.0, 1.5, 3.266667, 0.7]);
    for a in &mc.angles {
        assert_eq!(a.offset, -a.event_start);
        for c in &a.claps_in_angle_time {
            assert!(mc.claps.iter().any(|e| (e - a.event_start - c).abs() < 1e-5));
        }
    }

    let sh = truth::shake();
    assert_eq!(sh.frames.len(), 240);
    let max_j = sh.frames.iter().map(|f| f.jitter_x.abs().max(f.jitter_y.abs())).fold(0.0, f64::max);
    assert!(max_j > 30.0 && max_j < 100.0, "jitter {max_j}");

    let v = truth::vfr();
    assert_eq!(v.frames, v.timestamps.len());
    assert!(v.timestamps.windows(2).all(|w| w[1] > w[0]));
    assert!(v.min_gap < 0.02 && v.max_gap > 0.05);
    assert_eq!(v.frames as u64, razor_testkit::asset(id::PHONE_VFR).unwrap().video.as_ref().unwrap().frames);
}

/// Items on every track sorted and not overlapping, every media id in the bin, survives JSON.
fn check_project(p: &Project, seq: SequenceId) {
    let s = p.sequence(seq).unwrap();
    for t in s.tracks() {
        for w in t.items.windows(2) {
            assert!(w[0].end() <= w[1].start, "{} overlaps on {}", w[1].name, t.name);
        }
        for it in &t.items {
            assert!(it.duration > Time::ZERO);
            if let Some(m) = it.media() {
                assert!(p.media(m).is_some(), "{} points at missing media", it.name);
            }
        }
    }
    let back = Project::from_json(&p.to_json()).expect("round trip");
    assert_eq!(&back, p);
}

#[test]
fn reel_demo() {
    let d = demo(DemoKind::Reel);
    check_project(&d.project, d.sequence);
    let s = d.seq();
    assert_eq!((s.settings.width, s.settings.height), (1080, 1920));
    assert_eq!(s.video_tracks.len(), 3);
    assert_eq!(s.duration(), Time::from_frames(882, Rate::FPS_30));
    assert_eq!(s.video_tracks[0].items.len(), 7);
    assert_eq!(s.video_tracks[0].transitions.len(), 6);
    assert_eq!(s.video_tracks[2].items.len(), 3, "three titles on V3");
    assert!(s.markers.iter().any(|m| m.kind == MarkerKind::Chapter));
    assert_eq!(s.markers.iter().filter(|m| m.kind == MarkerKind::Beat).count(), 15);
    // Every instant has picture; the dissolve at 4 s mixes two clips.
    for t in [0.1, 3.9, 4.0, 9.0, 12.0, 18.0, 22.0, 28.0] {
        let g = resolve_frame(&d.project, d.sequence, Time::from_secs(t)).unwrap();
        assert!(!g.layers.is_empty(), "nothing at {t}");
    }
    let g = resolve_frame(&d.project, d.sequence, Time::from_secs(4.0)).unwrap();
    assert!(g.layers.iter().any(|l| matches!(l.source, LayerSource::Transition { .. })));
    // The music ducks under the talking head.
    let mus = s.audio_tracks[1].items[0].effect("razor.volume").unwrap();
    assert!(mus.get("level", Time::from_secs(13.0)).unwrap().f() < -15.0);
    assert!(mus.get("level", Time::from_secs(5.0)).unwrap().f() > -7.0);
}

#[test]
fn multicam_demo() {
    let d = demo(DemoKind::Multicam);
    check_project(&d.project, d.sequence);
    assert_eq!(d.project.multicams.len(), 1);
    let mc = &d.project.multicams[0];
    assert_eq!(mc.angles.len(), 4);
    assert_eq!(mc.angles[1].offset, Time::from_secs(-1.5));
    let s = d.seq();
    assert_eq!(s.video_tracks[0].items.len(), 11);
    assert_eq!(s.duration(), Time::from_secs(46.0));
    assert_eq!(s.markers.len(), 4);
}

#[test]
fn captions_demo() {
    let d = demo(DemoKind::Captions);
    check_project(&d.project, d.sequence);
    let s = d.seq();
    assert_eq!(s.captions.len(), 1);
    let cues = &s.captions[0].cues;
    let words: usize = cues.iter().map(|c| c.words.len()).sum();
    assert_eq!(words, truth::talking_head().word_count);
    for w in cues.windows(2) {
        assert!(w[0].end <= w[1].start);
    }
    assert!(cues.iter().all(|c| c.words.len() <= 6 && !c.text.is_empty()));
    let th = d.project.media(d.media_id(id::TALKING_HEAD)).unwrap();
    assert!(th.analysis.contains_key(&AnalysisKind::Transcript));
    // Captions show while he talks.
    let g = resolve_frame(&d.project, d.sequence, Time::from_secs(truth::talking_head().phrases[1].start + 0.5)).unwrap();
    assert_eq!(g.captions.len(), 1);
    assert!(s.markers.iter().any(|m| m.name.starts_with("Filler")));
    assert!(s.markers.iter().any(|m| m.name.starts_with("Dead air")));
}

#[test]
fn three_layers_demo() {
    let d = demo(DemoKind::ThreeLayers);
    check_project(&d.project, d.sequence);
    let g = resolve_frame(&d.project, d.sequence, Time::from_secs(10.0)).unwrap();
    assert_eq!(g.layers.len(), 3);
    assert_eq!((g.width, g.height), (1920, 1080));
}

#[test]
fn long_demo() {
    let (d, took) = bench::time(|| demo(DemoKind::Long));
    check_project(&d.project, d.sequence);
    assert_eq!(d.item_count(), LONG_ITEMS);
    let s = d.seq();
    assert_eq!(s.duration(), Time::from_secs(LONG_SECONDS as f64));
    assert_eq!(s.markers.len(), 360);
    assert!(s.video_tracks[0].transitions.len() > 50);
    eprintln!("long demo built in {:.0} ms", took.as_secs_f64() * 1000.0);
}

#[test]
fn demos_are_deterministic() {
    for k in DemoKind::ALL {
        assert_eq!(demo(k).project.to_json(), demo(k).project.to_json(), "{k:?}");
    }
}

#[test]
fn stats_and_targets() {
    let s = Stats::from_ms("x", (1..=100).map(|v| v as f64).collect());
    assert_eq!(s.min, 1.0);
    assert_eq!(s.max, 100.0);
    assert!((s.median - 50.5).abs() < 1e-9);
    assert!((s.p95 - 95.05).abs() < 1e-9);
    assert!((s.mean - 50.5).abs() < 1e-9);
    let mut r = Report::new("testkit self test");
    r.add(s).value("ram_mb", 400.0, "MB").value("fps", 59.5, "fps");
    r.expect(Target::new("x", Metric::P95, 96.0))
        .expect(Target::value_max("ram_mb", 1024.0, "MB"))
        .expect(Target::value_min("fps", 59.0, "fps"));
    assert!(r.passed(), "{}", r.summary());
    r.expect(Target::new("x", Metric::Max, 50.0));
    assert!(!r.passed());
    r.expect(Target::new("missing", Metric::P95, 1.0));
    assert!(r.checks.last().unwrap().value.is_none());
    let back: Report = serde_json::from_str(&r.to_json()).unwrap();
    // serde_json may move the last digit of a float, so compare what matters.
    assert_eq!((back.checks, back.values, back.stats.len()), (r.checks.clone(), r.values.clone(), 1));
}

#[test]
fn bench_runs_and_samples_process() {
    let mut calls = 0;
    let st = Bench::new("spin").warmup(2).iters(5).run(|| {
        calls += 1;
        (0..1000u64).sum::<u64>()
    });
    assert_eq!(calls, 7);
    assert_eq!(st.n, 5);
    let ps = bench::proc_stats().expect("process stats");
    assert!(ps.rss > 1_000_000 && ps.peak_rss >= ps.rss);
    let cpu = bench::CpuMeter::start(None).unwrap();
    let mut x = 0u64;
    let t = std::time::Instant::now();
    while t.elapsed().as_millis() < 60 {
        x = x.wrapping_add(std::hint::black_box(1));
    }
    assert!(cpu.percent().unwrap() >= 0.0);
    let mut ft = FrameTimes::new(60.0);
    for ms in [16.7, 16.6, 16.7, 40.0, 16.7] {
        ft.push_ms(ms);
    }
    let fs = ft.summary("ui");
    assert_eq!(fs.dropped, 1);
    let ev: Vec<bench::Event> = [("scrub_request", 10.0), ("scrub_shown", 42.0), ("scrub_request", 100.0), ("frame", 101.0), ("scrub_shown", 120.0)]
        .into_iter()
        .map(|(e, t)| bench::Event { t_ms: t, event: e.into(), data: serde_json::Value::Null })
        .collect();
    assert_eq!(bench::pair_latencies(&ev, "scrub_request", "scrub_shown"), vec![32.0, 20.0]);
}

/// Only runs where the library is (Baron's PC, the helper); skips elsewhere.
#[test]
fn library_files_are_there() {
    let Some(lib) = library() else {
        eprintln!("skipped: no library at {}", razor_testkit::library::root().display());
        return;
    };
    for a in &lib.manifest().assets {
        let p = lib.path(&a.id).unwrap_or_else(|| panic!("{} missing at {}", a.id, lib.asset_path(a).display()));
        assert_eq!(std::fs::metadata(&p).unwrap().len(), a.size_bytes, "{} changed size", a.id);
        for t in &a.truth {
            assert!(lib.file(t).is_file(), "{t}");
        }
    }
    let path = require_media!(id::TALKING_HEAD);
    assert!(path.ends_with("Talking Head.mp4"));
    // The real-footage index and its short copies (Baron's PC only; the helper has no real/).
    if let Some(real) = lib.real() {
        assert!(real.files.len() > 100);
        assert!(real.files.iter().all(|f| f.error.is_none()), "every real file probes");
        for c in &real.copied {
            assert!(lib.file(&c.file).is_file(), "{}", c.file);
            assert!(c.seconds <= 20.1);
        }
        assert_eq!(lib.real_clips().len(), real.copied.len());
    }
    // Demo media is online when the library is here.
    let d = demo(DemoKind::Reel);
    assert!(d.project.media.iter().all(|m| !m.offline));
}

/// The compiled-in truth matches the library's copy.
#[test]
fn embedded_truth_matches_library() {
    let Some(lib) = library() else { return };
    for (name, text) in truth::EMBEDDED {
        let disk = std::fs::read_to_string(lib.file(&format!("truth/{name}"))).unwrap();
        assert_eq!(disk.replace("\r\n", "\n"), text.replace("\r\n", "\n"), "{name} is stale: rerun testkit-manifest");
    }
}

/// Probing a library file again gives the manifest's MediaInfo (needs ffprobe on PATH).
#[test]
fn reprobe_matches_manifest() {
    let Some(lib) = library() else { return };
    if std::process::Command::new("ffprobe").arg("-version").output().is_err() {
        eprintln!("skipped: no ffprobe");
        return;
    }
    for asset_id in [id::IPHONE_HEVC_4K_VERTICAL, id::PHOTO_EXIF_ROTATED, id::TWO_AUDIO_STREAMS] {
        let a = lib.get(asset_id).unwrap();
        let p = razor_testkit::probe::probe(&lib.asset_path(a), false).unwrap();
        assert_eq!(p.media_info, a.media_info, "{asset_id}");
    }
}

/// Timing of the frame graph over the long demo, as an example of a bench test. Ignored so the
/// normal test run stays fast: `lowcargo.sh test -p razor-testkit --release -- --ignored`.
#[test]
#[ignore]
fn bench_resolve_frame_long() {
    let d = demo(DemoKind::Long);
    let mut t = 0i64;
    let stats = Bench::new("resolve_frame_long").warmup(20).iters(500).run(|| {
        t = (t + 7_919) % (LONG_SECONDS * 1000);
        resolve_frame(&d.project, d.sequence, Time::from_millis(t))
    });
    let build = Bench::new("build_long_demo").warmup(1).iters(5).run(|| demo(DemoKind::Long));
    let mut r = Report::new("testkit resolve_frame");
    r.add(stats).add(build).expect(Target::new("resolve_frame_long", Metric::P95, 2.0));
    if let Some(ps) = bench::proc_stats() {
        r.value("peak_rss_mb", ps.peak_mb(), "MB");
    }
    let path = r.write_default().unwrap();
    eprintln!("{}\nwritten to {}", r.summary(), path.display());
    assert!(r.passed(), "{}", r.summary());
}
