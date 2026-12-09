//! Ten seconds of the testkit's three-layer demo (three 1080p30 H.264 angles stacked, two of
//! them as half-size picture-in-pictures) through the real engine, decode pool, audio output and
//! razor-render's GPU compositor: a cold run (pipelines compiling, GPU clocks low) and a warm
//! run with every cache emptied in between.
//!
//! Sound never reaches the speakers: the runtime runs muted (the device plays zeros while the
//! decoders, the mixer and the audio clock all run for real).
//!
//! `cargo test -p razor-runtime --test playback -- --nocapture` prints the numbers.
//! `RAZOR_RUNTIME_CPU=1` uses the CPU fallback compositor instead (top layer only).

mod common;

use common::*;
use razor_core::{Rate, Time};
use razor_engine::{AudioOut, ClockSource, FrameHandle, Presented};
use razor_runtime::{CpuFrame, Runtime, RuntimeConfig};
#[cfg(feature = "gpu")]
use razor_runtime::GpuFrame;
use razor_testkit::{DemoKind, id, require_media};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PLAY: Duration = Duration::from_secs(10);
const START: f64 = 1.0;

fn wait_for(what: &str, limit: Duration, mut f: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < limit, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p).round() as usize]
}

struct Run<O> {
    wall: f64,
    moved: f64,
    presented: u64,
    dropped: u64,
    n_audio: usize,
    within_one: usize,
    clock: ClockSource,
    underruns: u64,
    /// A frame shown halfway through.
    mid: Option<Presented<O>>,
}

/// Play 10 s from START and measure. Caches are emptied first, so every frame decodes and
/// composites during the run.
fn play<O: FrameHandle>(rt: &Runtime<O>, label: &str) -> Run<O> {
    let rate = Rate::FPS_30;
    rt.program().set_cache_budget(0);
    rt.program().set_cache_budget(RuntimeConfig::default().engine.cache_bytes);
    rt.decode().cache().clear();
    rt.seek(Time::from_secs(START));
    let audio = rt.program_audio().expect("audio output").clone();
    let under0 = audio.output().status().underruns;
    let before = rt.stats();
    rt.play();
    let start = Instant::now();
    let mut offs: Vec<f64> = Vec::with_capacity(6000);
    let mut errs: Vec<i64> = Vec::with_capacity(6000);
    let mut mid = None;
    while start.elapsed() < PLAY {
        let a = audio.position();
        if let Some(p) = rt.latest() {
            if let Some(a) = a {
                offs.push((a - p.time).secs() * 1000.0);
                errs.push(p.time.frame(rate) - a.frame(rate));
            }
            if mid.is_none() && start.elapsed() > PLAY / 2 {
                mid = Some(p);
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
    let moved = (playhead - Time::from_secs(START)).secs();
    let n_audio = offs.len();
    let on_frame = errs.iter().filter(|e| **e == 0).count();
    let within_one = errs.iter().filter(|e| e.abs() <= 1).count();
    let mean = offs.iter().sum::<f64>() / n_audio.max(1) as f64;
    let (p5, p50, p95, max) = (pct(&mut offs, 0.05), pct(&mut offs, 0.5), pct(&mut offs, 0.95), pct(&mut offs, 1.0));
    let underruns = audio.output().status().underruns - under0;
    println!("--- {label}");
    println!(
        "played {wall:.2} s: playhead moved {moved:.3} s, {presented} frames presented ({:.2} fps), {dropped} dropped, clock {:?}",
        presented as f64 / wall,
        stats.clock
    );
    println!("engine: decode avg {:.1} ms, render avg {:.1} ms, plan-to-composite latency {:.1} ms", stats.decode_ms, stats.render_ms, stats.latency_ms);
    println!(
        "A/V over {n_audio} samples, audio clock minus start of the frame on screen: mean {mean:.1} ms, p5 {p5:.1}, median {p50:.1}, p95 {p95:.1}, max {max:.1} (in sync: 0 to 33.3)"
    );
    println!(
        "frame on screen is the audio clock's frame {:.1}% of the time, within one frame {:.1}%; audio underruns {underruns}",
        on_frame as f64 * 100.0 / n_audio.max(1) as f64,
        within_one as f64 * 100.0 / n_audio.max(1) as f64
    );
    Run { wall, moved, presented, dropped, n_audio, within_one, clock: stats.clock, underruns, mid }
}

fn check<O>(r: &Run<O>, has_device: bool) {
    assert!((r.moved - r.wall).abs() < 0.25, "playhead kept time: {:.3} s in {:.3} s", r.moved, r.wall);
    assert!(r.presented as f64 >= 0.9 * 30.0 * r.wall, "presented {} frames in {:.2} s", r.presented, r.wall);
    assert!(r.dropped as f64 <= 0.05 * 30.0 * r.wall, "{} dropped", r.dropped);
    if has_device {
        assert_eq!(r.clock, ClockSource::Audio, "audio is the master clock");
        assert!(r.n_audio > 1000);
        assert!(r.within_one as f64 >= 0.95 * r.n_audio as f64, "video within one frame of the audio clock");
        assert_eq!(r.underruns, 0);
    }
}

fn setup<O: FrameHandle>(rt: &Runtime<O>) -> Duration {
    let demo = razor_testkit::demo(DemoKind::ThreeLayers);
    rt.set_project(Arc::new(demo.project));
    rt.set_sequence(demo.sequence);
    rt.seek(Time::from_secs(START));
    let t0 = Instant::now();
    wait_for("the paused frame", Duration::from_secs(30), || rt.latest().is_some_and(|p| p.time == Time::from_secs(START)));
    t0.elapsed()
}

fn config() -> RuntimeConfig {
    let fine = std::env::var_os("RAZOR_COARSE_TIMER").is_none();
    RuntimeConfig { mute: true, source_monitor: false, fine_timer: fine, ..Default::default() }
}

#[test]
fn three_layer_demo_plays_in_sync_with_the_audio_clock() {
    for a in [id::CAM_A, id::CAM_B, id::CAM_C] {
        let _ = require_media!(a);
    }
    println!("process priority: {}", if priority_like_the_app() { "normal (like Razor.exe)" } else { "below normal (cargo wrapper)" });
    if cfg!(not(feature = "gpu")) || std::env::var_os("RAZOR_RUNTIME_CPU").is_some() {
        let rt: Runtime<CpuFrame> = Runtime::with_cpu_compositor(config());
        let first = setup(&rt);
        let status = rt.program_audio().unwrap().output().status();
        println!("CPU fallback compositor; device {:?}; first paused frame after {:.0} ms", status.device, first.as_secs_f64() * 1000.0);
        let p = rt.latest().unwrap();
        p.frame.save(scratch().join("Three Layers CPU paused.png")).unwrap();
        let r = play(&rt, "CPU compositor");
        if let Some(m) = &r.mid {
            m.frame.save(scratch().join("Three Layers CPU playing.png")).unwrap();
        }
        check(&r, !status.device.is_empty());
        return;
    }
    #[cfg(feature = "gpu")]
    gpu_run();
}

#[cfg(feature = "gpu")]
fn gpu_run() {

    let t0 = Instant::now();
    let (rt, gpu): (Runtime<GpuFrame>, _) = Runtime::with_gpu_compositor(config()).expect("a GPU");
    let opened = t0.elapsed();
    let first = setup(&rt);
    let status = rt.program_audio().unwrap().output().status();
    println!(
        "GPU {} opened in {:.0} ms; first paused frame after {:.0} ms; device {:?} at {} Hz, latency {:?}",
        gpu.describe(),
        opened.as_secs_f64() * 1000.0,
        first.as_secs_f64() * 1000.0,
        status.device,
        status.sample_rate,
        status.device_latency
    );
    let paused = rt.latest().unwrap();
    assert_eq!((paused.frame.width, paused.frame.height), (1920, 1080), "paused frames draw at full size");

    let cold = play(&rt, "cold run (first playback after opening the GPU)");
    let g1 = rt.gpu_stats().unwrap();
    let warm = play(&rt, "warm run (caches emptied, pipelines and clocks up)");
    let g2 = rt.gpu_stats().unwrap();
    let per = |a: f64, b: f64, n: u64| if n == 0 { 0.0 } else { (b - a) / n as f64 };
    let n = g2.frames - g1.frames;
    println!(
        "GPU compositor, warm run per frame: upload {:.2} ms ({} uploads), draw {:.2} ms, waiting on the GPU {:.2} ms; {} frames converted on the CPU first",
        per(g1.upload_ms, g2.upload_ms, n),
        g2.uploads - g1.uploads,
        per(g1.draw_ms, g2.draw_ms, n),
        per(g1.wait_ms, g2.wait_ms, n),
        g2.cpu_converted
    );
    let (sub, del) = rt.decode().counts();
    let a = rt.program_audio().unwrap().provider().stats();
    println!("decode requests {sub}, results {del}, hardware decoders {}; audio {a:?}", rt.decode().pool().hw_decoders());

    // Look at what was on screen.
    let mut reader = razor_render::Renderer::new(&gpu);
    for (name, p) in [("paused", Some(&paused)), ("playing", warm.mid.as_ref())] {
        if let Some(p) = p {
            let rgba = reader.read_rgba8(&p.frame).unwrap();
            razor_render::save_png(scratch().join(format!("Three Layers GPU {name}.png")), p.frame.width, p.frame.height, &rgba).unwrap();
        }
    }
    assert!(a.opens >= 1 && a.reads > 100, "audio decoded: {a:?}");
    check(&warm, !status.device.is_empty());
    let _ = cold;
}
