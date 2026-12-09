//! Ten seconds of the testkit's three-layer demo (three 1080p30 H.264 angles stacked) through
//! the real engine, decode pool, audio output and the CPU fallback compositor.
//!
//! Sound never reaches the speakers: the runtime runs muted (the device plays zeros while the
//! decoders, the mixer and the audio clock all run for real).
//!
//! `cargo test -p razor-runtime --test playback -- --nocapture` prints the numbers.

mod common;

use common::*;
use razor_core::{Rate, Time};
use razor_engine::{AudioOut, ClockSource};
use razor_runtime::{CpuFrame, Runtime, RuntimeConfig};
use razor_testkit::{DemoKind, id, require_media};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PLAY: Duration = Duration::from_secs(10);

fn wait_for(what: &str, limit: Duration, mut f: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < limit, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

struct Sample {
    /// Frame on screen.
    shown: Time,
    /// Audio clock at the same instant.
    audio: Option<Time>,
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p).round() as usize]
}

#[test]
fn three_layer_demo_plays_in_sync_with_the_audio_clock() {
    for a in [id::CAM_A, id::CAM_B, id::CAM_C] {
        let _ = require_media!(a);
    }
    let demo = razor_testkit::demo(DemoKind::ThreeLayers);
    let seq = demo.sequence;
    let rate = Rate::FPS_30;
    let fd = rate.frame_duration();
    let fine = std::env::var_os("RAZOR_COARSE_TIMER").is_none();
    let cfg = RuntimeConfig { mute: true, source_monitor: false, fine_timer: fine, ..Default::default() };
    let rt: Runtime<CpuFrame> = Runtime::with_cpu_compositor(cfg);
    rt.set_project(Arc::new(demo.project));
    rt.set_sequence(seq);
    rt.seek(Time::from_secs(1.0));

    // The paused frame comes up first.
    let t0 = Instant::now();
    wait_for("the paused frame", Duration::from_secs(20), || rt.latest().is_some_and(|p| p.time == Time::from_secs(1.0)));
    let first = t0.elapsed();
    let p = rt.latest().unwrap();
    assert_eq!((p.frame.width(), p.frame.height()), (1920, 1080), "paused frames draw at full size");
    p.frame.save(scratch().join("Three Layers paused 1s.png")).unwrap();

    let audio = rt.program_audio().expect("audio output").clone();
    let status = audio.output().status();
    let before = rt.stats();
    rt.play();
    let start = Instant::now();
    let mut samples: Vec<Sample> = Vec::with_capacity(6000);
    let mut saved = false;
    while start.elapsed() < PLAY {
        let a = audio.position();
        if let Some(p) = rt.latest() {
            samples.push(Sample { shown: p.time, audio: a });
            if !saved && start.elapsed() > Duration::from_secs(5) {
                p.frame.save(scratch().join("Three Layers playing.png")).unwrap();
                saved = true;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let stats = rt.stats();
    let playhead = rt.playhead();
    rt.pause();
    let wall = start.elapsed().as_secs_f64();

    let presented = stats.presented - before.presented;
    let dropped = stats.dropped - before.dropped;
    let moved = (playhead - Time::from_secs(1.0)).secs();
    // A/V: the frame on screen against the audio clock at the same instant. In sync, the
    // audio position lies inside the frame on screen: 0 <= offset < one frame.
    let mut offs: Vec<f64> = samples.iter().filter_map(|s| s.audio.map(|a| (a - s.shown).secs() * 1000.0)).collect();
    let n_audio = offs.len();
    let frame_err: Vec<i64> = samples.iter().filter_map(|s| s.audio.map(|a| s.shown.frame(rate) - a.frame(rate))).collect();
    let on_frame = frame_err.iter().filter(|e| **e == 0).count();
    let within_one = frame_err.iter().filter(|e| e.abs() <= 1).count();
    let mean = offs.iter().sum::<f64>() / n_audio.max(1) as f64;
    let (p5, p50, p95, max) = (pct(&mut offs, 0.05), pct(&mut offs, 0.5), pct(&mut offs, 0.95), pct(&mut offs, 1.0));
    let st = audio.output().status();
    let a_stats = audio.provider().stats();
    let (sub, del) = rt.decode().counts();

    println!("device: {:?} at {} Hz, latency {:?}", status.device, st.sample_rate, st.device_latency);
    println!("first paused frame after {:.0} ms; fine timer {fine}", first.as_secs_f64() * 1000.0);
    println!(
        "played {wall:.2} s: playhead moved {moved:.3} s, {presented} frames presented ({:.2} fps), {dropped} dropped, clock {:?}",
        presented as f64 / wall,
        stats.clock
    );
    println!(
        "decode: {sub} requests, {del} results, avg {:.1} ms; render avg {:.1} ms; latency {:.1} ms; hw decoders {}",
        stats.decode_ms,
        stats.render_ms,
        stats.latency_ms,
        rt.decode().pool().hw_decoders()
    );
    println!(
        "A/V over {n_audio} samples: audio minus frame start mean {mean:.1} ms, p5 {p5:.1}, median {p50:.1}, p95 {p95:.1}, max {max:.1} (one frame = {:.1} ms)",
        fd.secs() * 1000.0
    );
    println!(
        "frame on screen = audio's frame {:.1}% of the time, within one frame {:.1}%",
        on_frame as f64 * 100.0 / n_audio.max(1) as f64,
        within_one as f64 * 100.0 / n_audio.max(1) as f64
    );
    println!("audio: {} underruns, decoders opened {}, reads {}, seeks {}", st.underruns, a_stats.opens, a_stats.reads, a_stats.seeks);

    // The audio path decoded the real clip (muted at the device).
    assert!(a_stats.opens >= 1 && a_stats.reads > 100, "audio decoded: {a_stats:?}");
    assert!((moved - wall).abs() < 0.25, "playhead kept time: {moved:.3} s in {wall:.3} s");
    assert!(presented as f64 >= 0.9 * 30.0 * wall, "presented {presented} frames in {wall:.2} s");
    assert!(dropped as f64 <= 0.05 * 30.0 * wall, "{dropped} dropped");
    if !status.device.is_empty() {
        assert_eq!(stats.clock, ClockSource::Audio, "audio is the master clock");
        assert!(n_audio > 1000);
        assert!(within_one as f64 >= 0.95 * n_audio as f64, "video within one frame of the audio clock");
    } else {
        eprintln!("no audio device: the engine ran on the wall clock");
    }
}
