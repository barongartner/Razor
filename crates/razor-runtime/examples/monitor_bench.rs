//! Plays one clip in the source monitor and the program monitor through the real runtime
//! (razor-render on the GPU, the shared audio output muted: decoders, mixer and audio clock run
//! for real, the speakers get zeros) and prints what the picture and the sound did.
//!
//! The source monitor runs two ways:
//! - `seek`: how the app drove it before the playback fixes (2026-12-09): the UI seeked the
//!   paused source engine to a wall-clock time every 16.7 ms. No sound at all.
//! - `play`: how it plays now: the source engine plays the clip, with its sound.
//!
//! ```text
//! cargo run -p razor-runtime --features gpu --example monitor_bench -- [--secs 5] [--load 6]
//!     [--proxy <proxy file>] [--only seek|play|source|program] <clip>
//! ```
//!
//! `--load N` keeps N busy threads spinning at normal priority while it plays (CPU load, for
//! underruns); `RAZOR_AUDIO_NO_BOOST=1` and `--ahead <ms>` put the audio threads back the way
//! they were (normal priority, 80 ms render-ahead) for an A/B.

use razor_core::ops::PlaceMode;
use razor_core::{JobStatus, MediaId, Project, Proxy, Time};
use razor_engine::Engine;
use razor_runtime::{GpuFrame, MediaDecoder, Runtime, RuntimeConfig};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

struct Args {
    clip: PathBuf,
    proxy: Option<PathBuf>,
    secs: f64,
    load: usize,
    ahead: Option<u64>,
    only: Option<String>,
}

fn args() -> Args {
    let mut a = Args { clip: PathBuf::new(), proxy: None, secs: 5.0, load: 0, ahead: None, only: None };
    let mut it = std::env::args().skip(1);
    while let Some(x) = it.next() {
        match x.as_str() {
            "--secs" => a.secs = it.next().and_then(|v| v.parse().ok()).unwrap_or(5.0),
            "--load" => a.load = it.next().and_then(|v| v.parse().ok()).unwrap_or(0),
            "--ahead" => a.ahead = it.next().and_then(|v| v.parse().ok()),
            "--proxy" => a.proxy = it.next().map(PathBuf::from),
            "--only" => a.only = it.next(),
            _ => a.clip = PathBuf::from(x),
        }
    }
    a
}

/// N threads spinning until dropped.
struct Load(Arc<AtomicBool>, Vec<std::thread::JoinHandle<()>>);

impl Load {
    fn start(n: usize) -> Load {
        let stop = Arc::new(AtomicBool::new(false));
        let threads = (0..n)
            .map(|_| {
                let s = stop.clone();
                std::thread::spawn(move || {
                    let mut x = 1u64;
                    while !s.load(Ordering::Relaxed) {
                        for _ in 0..10_000 {
                            x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
                        }
                    }
                })
            })
            .collect();
        Load(stop, threads)
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
        for t in self.1.drain(..) {
            let _ = t.join();
        }
    }
}

/// Forget the decoded frames and `e`'s composited frames, so its run decodes from scratch. The
/// other monitor keeps its paused frame (decoding that again would compete with the run).
fn cold(rt: &Runtime<GpuFrame>, e: &Engine<MediaDecoder, GpuFrame>) {
    e.set_cache_budget(0);
    e.set_cache_budget(RuntimeConfig::default().engine.cache_bytes);
    e.flush();
    rt.decode().cache().clear();
}

fn wait(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let t0 = Instant::now();
    while !f() {
        if t0.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

struct Seen {
    distinct: usize,
    /// Samples (every 2 ms) where the frame on screen was more than two frames behind time.
    behind: usize,
    samples: usize,
}

/// Watch `eng` for `secs`: distinct frames shown and how often the picture lagged the clock
/// (`now` gives where playback should be).
fn watch(eng: &Engine<MediaDecoder, GpuFrame>, secs: f64, frame: Time, mut tick: impl FnMut(Duration), now: impl Fn(Duration) -> Time) -> Seen {
    let t0 = Instant::now();
    let mut last: Option<Time> = None;
    let mut s = Seen { distinct: 0, behind: 0, samples: 0 };
    while t0.elapsed().as_secs_f64() < secs {
        let el = t0.elapsed();
        tick(el);
        if let Some(p) = eng.latest() {
            if last != Some(p.time) {
                last = Some(p.time);
                s.distinct += 1;
            }
            s.samples += 1;
            if now(el) - p.time > frame + frame {
                s.behind += 1;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    s
}

fn main() -> anyhow::Result<()> {
    let a = args();
    let info = razor_media::probe(&a.clip)?;
    let rate = info.video.as_ref().map(|v| v.rate).unwrap_or_default();
    let mut p = Project::new("monitor bench");
    let seq = p.active_sequence.unwrap();
    let path = a.clip.to_string_lossy().to_string();
    let m: MediaId = p.import_media(&path, info.clone(), None)?;
    let (v, au) = {
        let s = p.sequence(seq).unwrap();
        (s.video_tracks.first().map(|t| t.id), s.audio_tracks.first().map(|t| t.id))
    };
    p.add_clip(seq, m, None, Time::ZERO, v, au, PlaceMode::Overwrite)?;
    if let Some(px) = &a.proxy {
        let pi = razor_media::probe(px)?;
        let (w, h) = pi.display_size().unwrap_or((0, 0));
        p.media_mut(m).unwrap().proxy = Some(Proxy { path: px.to_string_lossy().to_string(), width: w, height: h, status: JobStatus::Done });
    }
    let p = Arc::new(p);
    let mut cfg = RuntimeConfig { mute: true, ..Default::default() };
    if let (Some(o), Some(ms)) = (cfg.audio.as_mut(), a.ahead) {
        o.render_ahead = Duration::from_millis(ms);
    }
    let (rt, gpu) = Runtime::with_gpu_compositor(cfg)?;
    rt.set_project(p.clone());
    rt.set_sequence(seq);
    rt.set_source(m);
    let src = rt.source().expect("source monitor");
    let audio = rt.program_audio().expect("audio output").clone();
    println!(
        "{}: {} {}x{} {:.3} fps, {:.1} s; {}; GPU {}; load {} threads; audio {:?}",
        a.clip.file_name().unwrap().to_string_lossy(),
        info.video.as_ref().map(|v| v.codec.as_str()).unwrap_or("-"),
        info.video.as_ref().map(|v| v.width).unwrap_or(0),
        info.video.as_ref().map(|v| v.height).unwrap_or(0),
        rate.fps(),
        info.duration.secs(),
        if a.proxy.is_some() { "reading the proxy" } else { "reading the original" },
        gpu.describe(),
        a.load,
        audio.output().status().device
    );
    let start = Time::from_secs(0.2);
    let fd = rate.frame_duration();
    let secs = a.secs.min(info.duration.secs() - 0.5).max(1.0);
    // --only seek | play | source (both) | program
    let only = a.only.as_deref();
    let want_seek = matches!(only, None | Some("source") | Some("seek"));
    let want_play = matches!(only, None | Some("source") | Some("play"));
    let want_program = matches!(only, None | Some("program"));

    if want_seek {
        // The old way: seek the paused source engine to the wall clock every UI frame.
        cold(&rt, src);
        src.seek(start);
        wait(Duration::from_secs(20), || src.latest().is_some_and(|f| f.time <= start && start - f.time < fd));
        let _load = Load::start(a.load);
        let s0 = src.stats();
        let mut next = Duration::ZERO;
        let seen = watch(
            src,
            secs,
            fd,
            |el| {
                if el >= next {
                    src.seek(start + Time::from_secs(el.as_secs_f64()));
                    next = el + Duration::from_micros(16_667);
                }
            },
            |el| start + Time::from_secs(el.as_secs_f64()),
        );
        let s1 = src.stats();
        println!(
            "source, seek every UI frame (before): {} different frames in {secs:.1} s ({:.1} fps), picture more than 2 frames behind {:.0}% of the time, {} frames presented, no sound",
            seen.distinct,
            seen.distinct as f64 / secs,
            seen.behind as f64 * 100.0 / seen.samples.max(1) as f64,
            s1.presented - s0.presented
        );
        drop(_load);
    }

    if want_play {
        // Now: the source engine plays the clip, with its sound.
        src.seek(Time::from_secs(5.5));
        cold(&rt, src);
        src.seek(start);
        wait(Duration::from_secs(20), || src.latest().is_some_and(|f| f.time <= start && start - f.time < fd));
        let _load = Load::start(a.load);
        let s0 = src.stats();
        let u0 = audio.output().status();
        rt.play_source();
        let seen = watch(src, secs, fd, |_| {}, |_| src.playhead());
        let s1 = src.stats();
        let u1 = audio.output().status();
        let heard = rt.source_has_audio();
        rt.pause_source();
        println!(
            "source, engine plays it (after): {} different frames in {secs:.1} s ({:.1} fps), picture more than 2 frames behind the clock {:.0}% of the time, {} presented, {} dropped, audio underruns {}, audio skips {}, clock {:?}, sound from the source: {heard}, decode {:.1} ms, render {:.1} ms",
            seen.distinct,
            seen.distinct as f64 / secs,
            seen.behind as f64 * 100.0 / seen.samples.max(1) as f64,
            s1.presented - s0.presented,
            s1.dropped - s0.dropped,
            u1.underruns - u0.underruns,
            u1.skips - u0.skips,
            s1.clock,
            s1.decode_ms,
            s1.render_ms
        );
    }

    if want_program {
        cold(&rt, rt.program());
        rt.seek(start);
        wait(Duration::from_secs(20), || rt.latest().is_some_and(|f| f.time <= start && start - f.time <= p.sequence(seq).unwrap().settings.rate.frame_duration()));
        let _load = Load::start(a.load);
        let s0 = rt.stats();
        let u0 = audio.output().status();
        let (c0, d0, ss0, k0) = (rt.decode().counts(), rt.decode().pool().decoded(), src.stats(), rt.decode().pool().seeks());
        rt.play();
        let seq_fd = p.sequence(seq).unwrap().settings.rate.frame_duration();
        let seen = watch(rt.program(), secs, seq_fd, |_| {}, |_| rt.playhead());
        let s1 = rt.stats();
        let u1 = audio.output().status();
        let moved = rt.playhead() - start;
        let (c1, d1, ss1, k1) = (rt.decode().counts(), rt.decode().pool().decoded(), src.stats(), rt.decode().pool().seeks());
        rt.pause();
        println!(
            "  decode requests {} (source engine's: {} presented, {} cache misses), {} frames decoded, {} seeks",
            c1.0 - c0.0,
            ss1.presented - ss0.presented,
            ss1.cache_misses - ss0.cache_misses,
            d1 - d0,
            k1 - k0
        );
        println!(
            "program: {} different frames in {secs:.1} s ({:.1} fps), playhead moved {:.2} s, {} presented, {} dropped, audio underruns {}, audio skips {}, clock {:?}, preview scale {:.2}, decode {:.1} ms, render {:.1} ms",
            seen.distinct,
            seen.distinct as f64 / secs,
            moved.secs(),
            s1.presented - s0.presented,
            s1.dropped - s0.dropped,
            u1.underruns - u0.underruns,
            u1.skips - u0.skips,
            s1.clock,
            s1.preview_scale,
            s1.decode_ms,
            s1.render_ms
        );
    }
    Ok(())
}
