//! `MediaAudio` and `ProgramAudio` on real files. Nothing here makes sound: offline renders
//! never touch a device, and the one output test runs muted.

mod common;

use razor_audio::{AudioProvider, OutputConfig, render_offline};
use razor_core::ops::PlaceMode;
use razor_core::*;
use razor_engine::{AudioOut, AudioProgram};
use razor_media::AudioDecoder;
use razor_runtime::{MediaAudio, ProgramAudio};
use razor_testkit::{DemoKind, id, require_media};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn all() -> TimeRange {
    TimeRange::new(Time::ZERO, Time::MAX)
}

fn straight(path: &std::path::Path, from: f64, to: f64) -> Vec<f32> {
    let mut d = AudioDecoder::open(path, Some(1), 48000, 2).unwrap();
    let mut v = Vec::new();
    d.read_range(TimeRange::new(Time::from_secs(from), Time::from_secs(to)), &mut v).unwrap();
    v
}

fn max_diff(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max)
}

#[test]
fn sequence_audio_matches_a_straight_decode_and_never_reseeks() {
    let cam_a = require_media!(id::CAM_A);
    let demo = razor_testkit::demo(DemoKind::ThreeLayers);
    let p = Arc::new(demo.project);
    let prov = MediaAudio::new();
    prov.set_project(p.clone());
    let g = resolve_audio(&p, demo.sequence, all()).unwrap();
    // A1 holds angle A from source 5 s (event 5 s, angle A starts at event 0).
    let out = render_offline(&g, TimeRange::new(Time::from_secs(2.0), Time::from_secs(6.0)), &*prov);
    let want = straight(&cam_a, 7.0, 11.0);
    let d = max_diff(&out, &want);
    let s = prov.stats();
    println!("4 s of A1 through the mixer vs a straight decode: max difference {d:e}; {s:?}");
    assert!(d < 1e-5, "mixer output differs from the file by {d}");
    assert!(want.iter().any(|v| v.abs() > 0.01), "the clip has sound");
    assert_eq!(s.opens, 1);
    assert_eq!(s.seeks, 1, "one seek to the start, then continuous reads");
}

#[test]
fn nested_sequence_sounds_like_its_inside() {
    let _ = require_media!(id::CAM_A);
    let demo = razor_testkit::demo(DemoKind::ThreeLayers);
    let mut p = demo.project;
    let inner = demo.sequence;
    let settings = p.sequence(inner).unwrap().settings.clone();
    let outer = p.add_sequence("Outer", settings);
    let a1 = p.sequence(outer).unwrap().audio_tracks[0].id;
    // Inner 2 s to 6 s, placed at outer 1 s.
    let (_, audio) = p.make_nested_clip(inner, Some(TimeRange::new(Time::from_secs(2.0), Time::from_secs(6.0))), Time::from_secs(1.0), false, true).unwrap();
    p.place_item(outer, a1, audio.expect("nested sound"), PlaceMode::Overwrite).unwrap();
    let p = Arc::new(p);
    let prov = MediaAudio::new();
    prov.set_project(p.clone());
    let gi = resolve_audio(&p, inner, all()).unwrap();
    let go = resolve_audio(&p, outer, all()).unwrap();
    assert!(go.segments.iter().any(|s| s.source == AudioSource::Nested { sequence: inner }));
    let want = render_offline(&gi, TimeRange::new(Time::from_secs(2.0), Time::from_secs(6.0)), &*prov);
    let got = render_offline(&go, TimeRange::new(Time::from_secs(1.0), Time::from_secs(5.0)), &*prov);
    let d = max_diff(&got, &want);
    println!("nested 4 s vs the inner sequence: max difference {d:e}");
    assert!(d < 1e-5);
    // Outside the nested clip: silence.
    let before = render_offline(&go, TimeRange::new(Time::ZERO, Time::from_millis(900)), &*prov);
    assert!(before.iter().all(|v| *v == 0.0));
}

#[test]
fn two_places_in_one_file_get_two_decoders() {
    let cam_a = require_media!(id::CAM_A);
    let mut p = Project::new("t");
    let m = razor_testkit::add_media(&mut p, id::CAM_A);
    let p = Arc::new(p);
    let seg = |track: u64, item: u64, src: f64| AudioSegment {
        track: TrackId(track),
        item: ItemId(item),
        start: Time::ZERO,
        duration: Time::from_secs(3.0),
        source: AudioSource::Media { media: m, stream: 1 },
        source_in: Time::from_secs(src),
        speed: Speed::default(),
        effects: Vec::new(),
    };
    let mix = |t: u64| AudioTrackMix { track: TrackId(t), volume_db: 0.0, pan: 0.0, muted: false, solo: false, effects: Vec::new() };
    let g = AudioGraph {
        sample_rate: 48000,
        channels: 2,
        segments: vec![seg(1, 1, 5.0), seg(2, 2, 20.0)],
        tracks: vec![mix(1), mix(2)],
        fades: Vec::new(),
        master_effects: Vec::new(),
        master_volume_db: -6.0206,
    };
    let prov = MediaAudio::new();
    prov.set_project(p);
    let out = render_offline(&g, TimeRange::new(Time::ZERO, Time::from_secs(3.0)), &*prov);
    let (a, b) = (straight(&cam_a, 5.0, 8.0), straight(&cam_a, 20.0, 23.0));
    let want: Vec<f32> = a.iter().zip(&b).map(|(x, y)| (x + y) * 0.5).collect();
    let d = max_diff(&out, &want);
    let s = prov.stats();
    println!("same file at 5 s and 20 s at once: max difference {d:e}; {s:?}; {} decoders open", prov.open_decoders());
    assert!(d < 1e-4);
    assert_eq!(s.opens, 2, "one decoder per place");
    assert_eq!(s.seeks, 2, "each seeks once, then reads on");
}

#[test]
fn offline_media_and_unknown_files_read_silence() {
    let mut p = Project::new("t");
    let m = razor_testkit::add_media(&mut p, id::CAM_A);
    p.media_mut(m).unwrap().path = r"F:\nowhere\gone.mp4".into();
    // Not marked offline (testkit marks media offline on a machine without the test files), so
    // the provider really tries to open it.
    p.media_mut(m).unwrap().offline = false;
    let prov = MediaAudio::new();
    prov.set_project(Arc::new(p));
    let mut buf = vec![1.0f32; 2048];
    let src = AudioSource::Media { media: m, stream: 1 };
    assert_eq!(prov.read(&src, Time::ZERO, 1024, 48000, 2, &mut buf), 0);
    assert_eq!(prov.read(&src, Time::from_millis(21), 1024, 48000, 2, &mut buf), 0);
    assert_eq!(prov.stats().failures, 1, "a file that won't open is tried once per revision");
    assert_eq!(prov.read(&AudioSource::Media { media: MediaId(999), stream: 1 }, Time::ZERO, 1024, 48000, 2, &mut buf), 0);
}

/// The engine-facing output, muted: position is None until sound is out, then follows the
/// device clock; stopping clears it; speeds past 8x are refused.
#[test]
fn program_audio_clock_semantics() {
    let _ = require_media!(id::CAM_A);
    let demo = razor_testkit::demo(DemoKind::ThreeLayers);
    let p = Arc::new(demo.project);
    let out = ProgramAudio::start(OutputConfig::default(), true);
    let st = out.output().status();
    if st.device.is_empty() {
        eprintln!("skipped: no audio device ({:?})", st.last_error);
        return;
    }
    out.set_program(AudioProgram::Sequence { project: p.clone(), sequence: demo.sequence });
    assert_eq!(out.position(), None, "stopped");
    let from = Time::from_secs(3.0);
    assert!(out.play(from, 1.0));
    let t0 = Instant::now();
    assert_eq!(out.position(), None, "nothing audible the instant play starts");
    let mut first = None;
    while t0.elapsed() < Duration::from_secs(2) {
        if let Some(t) = out.position() {
            first = Some((t0.elapsed(), t));
            break;
        }
        std::thread::sleep(Duration::from_micros(500));
    }
    let (lat, t) = first.expect("audio became audible");
    assert!(t >= from && (t - from).secs() <= lat.as_secs_f64() + 0.01, "first audible position {t} after {lat:?}");
    std::thread::sleep(Duration::from_millis(500));
    let w0 = Instant::now();
    let a = out.position().unwrap();
    std::thread::sleep(Duration::from_millis(1000));
    let b = out.position().unwrap();
    let rate = (b - a).secs() / w0.elapsed().as_secs_f64();
    println!("first audible after {:.1} ms at {t}; clock rate {rate:.4} of wall; device latency {:?}", lat.as_secs_f64() * 1000.0, out.output().status().device_latency);
    assert!((rate - 1.0).abs() < 0.02);
    // Seek while playing: the old position never leaks through.
    let to = Time::from_secs(1.0);
    assert!(out.play(to, 1.0));
    let t1 = Instant::now();
    while t1.elapsed() < Duration::from_millis(300) {
        if let Some(t) = out.position() {
            assert!(t >= to && t < to + Time::from_millis(320), "after a seek back to {to} the clock read {t}");
        }
        std::thread::sleep(Duration::from_micros(300));
    }
    out.stop();
    assert_eq!(out.position(), None);
    assert!(!out.play(from, 16.0), "16x shuttle runs on the wall clock");
    assert_eq!(out.position(), None);
    assert!(out.provider().stats().reads > 10, "the program decoded while muted");
}
