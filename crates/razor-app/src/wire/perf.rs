//! The UI benchmark behind `RAZOR_SHOT_PERF=<folder of clips>` (see `script.rs`): imports the
//! clips, builds a 200 item timeline on 10 tracks (5 video, 5 audio, linked pairs) through one
//! History edit, waits for thumbnails and waveforms, then zooms, pans, scrubs, plays, drags a
//! linked clip, ripple trims and drags an inspector slider (Scale of the top clip, a new
//! revision every frame the way the inspector previews it) and reports p50, p95 and max frame
//! times per phase.
//!
//! Make the clips with `bash crates/razor-app/bench/make-clips.sh <folder>`.
//!
//! - `RAZOR_SHOT_PERF_FRAMES=<n>`: frames per phase (default 240).
//! - `RAZOR_SHOT_PERF_CLIPS=<n>`: linked clips per track pair (default 20, so 200 items; 190
//!   makes a 1900 item timeline).
//! - `RAZOR_SHOT_PERF_OUT=<file>`: where the report goes (default `<shot>.perf.txt`).
//!
//! The numbers per frame: "UI" is the app's own update (everything `RazorApp::ui` does on the
//! UI thread), "CPU" is eframe's whole frame on the CPU (update, tessellation and handing the
//! frame to wgpu), "interval" is wall time between frames (under xvfb this is mostly the
//! software rasterizer, not Razor).

use crate::app::RazorApp;
use eframe::egui;
use crate::timeline::script::{Script, ScriptKind};
use razor_core::{ops, Time, TimeRange, TrackKind};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Linked clips per video/audio track pair (5 pairs: 20 make 200 items).
fn clips_per_pair() -> usize {
    std::env::var("RAZOR_SHOT_PERF_CLIPS").ok().and_then(|v| v.parse().ok()).unwrap_or(20usize).max(1)
}
const PAIRS: usize = 5;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Phase {
    Zoom,
    Pan,
    Scrub,
    Play,
    Drag,
    Trim,
    Slider,
}

impl Phase {
    const ALL: [Phase; 7] = [Phase::Zoom, Phase::Pan, Phase::Scrub, Phase::Play, Phase::Drag, Phase::Trim, Phase::Slider];
    fn name(self) -> &'static str {
        match self {
            Phase::Zoom => "zoom (fit to frame level and back)",
            Phase::Pan => "pan (zoomed in, whole sequence)",
            Phase::Scrub => "scrub (seek every frame)",
            Phase::Play => "play (1x)",
            Phase::Drag => "drag a linked clip (snapping)",
            Phase::Trim => "live ripple trim",
            Phase::Slider => "inspector slider (Scale, every frame)",
        }
    }
}

#[derive(Default, Clone)]
struct Samples {
    ui: Vec<f32>,
    cpu: Vec<f32>,
    interval: Vec<f32>,
}

enum State {
    Import,
    WaitImport { want: usize, since: Instant },
    Place,
    Settle { since: Instant, frames: u32 },
    Run { phase: usize, frame: u32 },
    Done,
}

pub struct Bench {
    dir: PathBuf,
    frames: u32,
    state: State,
    samples: Vec<Samples>,
    /// Phase drawn by the frame now finishing (its numbers arrive next tick).
    measuring: Option<usize>,
    last_tick: Option<Instant>,
}

impl std::fmt::Debug for Bench {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Bench({})", self.dir.display())
    }
}

fn clips(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| crate::shell::import::is_media(p)).collect()).unwrap_or_default();
    v.sort();
    v
}

impl Bench {
    pub fn new(dir: PathBuf) -> Bench {
        let frames = std::env::var("RAZOR_SHOT_PERF_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(240u32).max(10);
        Bench { dir, frames, state: State::Import, samples: vec![Samples::default(); Phase::ALL.len()], measuring: None, last_tick: None }
    }

    /// One step per UI frame. True once the report is written.
    pub fn tick(&mut self, app: &mut RazorApp, ctx: &egui::Context) -> bool {
        ctx.request_repaint();
        let now = Instant::now();
        // The frame that just ran belongs to `measuring`; the app's own update time for it is
        // the previous frame's `frame_ms` (it is set after this tick), so sample both a frame
        // late: one frame of skew inside a phase of hundreds.
        if let (Some(i), Some(last)) = (self.measuring, self.last_tick) {
            let s = &mut self.samples[i];
            s.ui.push(app.frame_ms);
            s.cpu.push(app.last_cpu);
            s.interval.push(now.duration_since(last).as_secs_f32() * 1000.0);
        }
        self.last_tick = Some(now);
        self.measuring = None;
        match std::mem::replace(&mut self.state, State::Done) {
            State::Import => {
                let files = clips(&self.dir);
                if files.is_empty() {
                    eprintln!("perf: no clips in {}; make them with crates/razor-app/bench/make-clips.sh", self.dir.display());
                    return true;
                }
                eprintln!("perf: importing {} clips from {}", files.len(), self.dir.display());
                let want = app.cx.project.media.len() + files.len();
                app.import(files, None, ctx);
                self.state = State::WaitImport { want, since: now };
            }
            State::WaitImport { want, since } => {
                if (app.importer.busy() || app.cx.project.media.len() < want) && since.elapsed() < Duration::from_secs(120) {
                    self.state = State::WaitImport { want, since };
                } else {
                    eprintln!("perf: {} media in the bin", app.cx.project.media.len());
                    self.state = State::Place;
                }
            }
            State::Place => {
                place(app);
                let s = app.cx.sequence();
                eprintln!("perf: timeline has {} items on {} tracks, {:.1} s", s.items().count(), s.video_tracks.len() + s.audio_tracks.len(), s.duration().secs());
                app.timeline.fit();
                self.state = State::Settle { since: now, frames: 0 };
            }
            State::Settle { since, frames } => {
                let pending = app.wire.as_ref().map(|w| w.visuals.pending()).unwrap_or(0);
                if (pending > 0 || frames < 30) && since.elapsed() < Duration::from_secs(180) {
                    self.state = State::Settle { since, frames: frames + 1 };
                } else {
                    eprintln!("perf: thumbnails and waveforms ready after {:.1} s ({pending} still pending)", since.elapsed().as_secs_f32());
                    self.state = State::Run { phase: 0, frame: 0 };
                }
            }
            State::Run { phase, frame } => {
                if phase >= Phase::ALL.len() {
                    self.report(app);
                    return true;
                }
                let p = Phase::ALL[phase];
                if frame == 0 {
                    eprintln!("perf: {}", p.name());
                }
                if frame >= self.frames {
                    if p == Phase::Play {
                        app.pause();
                    }
                    app.timeline.script = None;
                    self.state = State::Run { phase: phase + 1, frame: 0 };
                } else {
                    drive(app, p, frame as f64 / self.frames as f64, frame);
                    // Skip the first few frames of a phase (setup, the previous phase's tail).
                    if frame >= 3 {
                        self.measuring = Some(phase);
                    }
                    self.state = State::Run { phase, frame: frame + 1 };
                }
            }
            State::Done => return true,
        }
        false
    }

    fn report(&self, app: &RazorApp) {
        let s = app.cx.sequence();
        let mut out = String::new();
        out.push_str("Razor UI benchmark (RAZOR_SHOT_PERF)\n");
        out.push_str(&format!("GPU: {}\n", app.gpu));
        out.push_str(&format!("Timeline: {} items on {} tracks, {}\n", s.items().count(), s.video_tracks.len() + s.audio_tracks.len(), s.duration().timecode(s.settings.rate)));
        out.push_str(&format!("Frames per phase: {}\n\n", self.frames));
        out.push_str("phase                                  UI ms p50 / p95 / max      CPU ms p50 / p95 / max     interval ms p50 / p95 / max\n");
        let f = |v: &[f32]| {
            let (a, b, c) = crate::profile::percentiles(v);
            format!("{a:6.2} {b:6.2} {c:7.2}")
        };
        let mut all = Samples::default();
        for (i, p) in Phase::ALL.iter().enumerate() {
            let x = &self.samples[i];
            out.push_str(&format!("{:<38} {}      {}     {}\n", p.name(), f(&x.ui), f(&x.cpu), f(&x.interval)));
            all.ui.extend(&x.ui);
            all.cpu.extend(&x.cpu);
            all.interval.extend(&x.interval);
        }
        out.push_str(&format!("{:<38} {}      {}     {}\n", "all", f(&all.ui), f(&all.cpu), f(&all.interval)));
        eprintln!("{out}");
        let path = std::env::var_os("RAZOR_SHOT_PERF_OUT")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("RAZOR_SHOT").map(|p| PathBuf::from(p).with_extension("perf.txt")))
            .unwrap_or_else(|| crate::shell::paths::root().join("Perf.txt"));
        match std::fs::write(&path, out) {
            Ok(()) => eprintln!("perf: report written to {}", path.display()),
            Err(e) => eprintln!("perf: couldn't write {}: {e}", path.display()),
        }
    }
}

/// 5 video and 5 audio tracks, 20 linked clips on each pair, in one undo step.
fn place(app: &mut RazorApp) {
    let seq = app.cx.seq;
    let media: Vec<_> = app.cx.project.media.iter().filter(|m| m.info.video.is_some() && !m.info.audio.is_empty()).map(|m| (m.id, m.info.duration)).collect();
    if media.is_empty() {
        eprintln!("perf: no clips with both picture and sound");
        return;
    }
    let per_pair = clips_per_pair();
    app.cx.edit("Build Benchmark Timeline", |p| {
        for kind in [TrackKind::Video, TrackKind::Audio] {
            loop {
                let s = p.sequence(seq).expect("sequence");
                let n = if kind == TrackKind::Video { s.video_tracks.len() } else { s.audio_tracks.len() };
                if n >= PAIRS {
                    break;
                }
                p.add_track(seq, kind, None)?;
            }
        }
        let s = p.sequence(seq).expect("sequence");
        let pairs: Vec<_> = (0..PAIRS).map(|k| (s.video_tracks[k].id, s.audio_tracks[k].id)).collect();
        for (k, (v, a)) in pairs.into_iter().enumerate() {
            let mut at = Time::from_secs(k as f64 * 0.4);
            for i in 0..per_pair {
                let (m, dur) = media[(k * per_pair + i) % media.len()];
                let start = Time::from_secs((i % 3) as f64 * 0.5);
                let len = Time::from_secs(2.0 + (i % 4) as f64 * 0.5).min(dur - start);
                p.add_clip(seq, m, Some(TimeRange::new(start, start + len)), at, Some(v), Some(a), ops::PlaceMode::Overwrite)?;
                at += len;
                if i % 5 == 4 {
                    at += Time::from_secs(1.0);
                }
            }
        }
        Ok(())
    });
}

fn drive(app: &mut RazorApp, p: Phase, k: f64, frame: u32) {
    let rate = app.cx.rate();
    let dur = app.cx.sequence().duration();
    let width = app.timeline.last.map(|g| g.tracks.width()).unwrap_or(1500.0) as f64;
    let (fit, _) = crate::timeline::geom::fit(dur, width as f32);
    match p {
        Phase::Zoom => {
            if frame == 0 {
                app.seek(Time::from_secs(dur.secs() * 0.5).round_frame(rate));
            }
            let (lo, hi) = (fit.ln(), (rate.fps() * 40.0).ln());
            let x = 0.5 - 0.5 * (k * std::f64::consts::TAU).cos();
            app.timeline.pps = (lo + (hi - lo) * x).exp();
            app.timeline.scroll = (app.cx.playhead.secs() - width / 2.0 / app.timeline.pps).max(0.0);
        }
        Phase::Pan => {
            app.timeline.pps = fit * 8.0;
            let visible = width / app.timeline.pps;
            app.timeline.scroll = (k * (dur.secs() - visible).max(0.0)).max(0.0);
        }
        Phase::Scrub => {
            app.timeline.pps = fit;
            app.timeline.scroll = 0.0;
            app.seek(Time::from_secs(dur.secs() * k).round_frame(rate));
        }
        Phase::Play => {
            if frame == 0 {
                app.timeline.pps = fit;
                app.timeline.scroll = 0.0;
                app.seek(Time::ZERO);
                app.play(1.0);
            }
        }
        // What the inspector does while a slider is dragged: the value goes straight into the
        // project and the revision moves (panels/edit.rs, Change::Preview).
        Phase::Slider => {
            let seq = app.cx.seq;
            if frame == 0 {
                app.timeline.pps = fit;
                app.timeline.scroll = 0.0;
                app.seek(Time::from_secs(5.0).round_frame(rate));
            }
            let at = app.cx.playhead;
            let target = app.cx.sequence().video_tracks.iter().rev().find_map(|t| {
                let it = &t.items[t.item_at(at)?];
                it.effects.iter().find(|e| e.kind == "razor.transform").map(|e| (it.id, e.id))
            });
            if let Some((item, effect)) = target {
                let v = 100.0 + 50.0 * (k * std::f64::consts::TAU).sin();
                if app.cx.project.set_param(seq, item, effect, "scale", razor_core::Value::Float(v), None).is_ok() {
                    app.cx.project.revision += 1;
                }
            }
        }
        // The timeline's own scripted drags, through the same code as the mouse.
        Phase::Drag | Phase::Trim => {
            if frame == 0 {
                app.timeline.pps = fit * 3.0;
                app.timeline.scroll = 0.0;
                let kind = if p == Phase::Drag { ScriptKind::Move } else { ScriptKind::Trim };
                let total = std::env::var("RAZOR_SHOT_PERF_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(240u32).max(10);
                app.timeline.script = Some(Script::new(kind, total, false));
            }
        }
    }
}
