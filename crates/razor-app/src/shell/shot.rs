//! Screenshot and benchmark modes, for checking the look and the speed without a person at the
//! keyboard.
//!
//! - `RAZOR_SHOT=<png>` opens, renders a few frames, saves a screenshot and exits.
//!   `RAZOR_SHOT_PAGE=media|edit|color|audio|export`, `RAZOR_SHOT_PROJECT=<file.razor>` or
//!   `RAZOR_SHOT_DEMO=<cuts>` (build the demo edit), `RAZOR_SHOT_PLAYHEAD=<secs>`,
//!   `RAZOR_SHOT_PPS=<pixels per second>`, `RAZOR_SHOT_SELECT=1` (select the clip under the
//!   playhead), `RAZOR_SHOT_SAFE=1`, `RAZOR_SHOT_DRAG=move|trim` (freeze a drag mid-way),
//!   `RAZOR_SHOT_TOOL=<tool name>`.
//! - `RAZOR_BENCH=<frames per phase>` runs scripted zoom sweeps, a clip drag and a live trim,
//!   then writes frame times next to the screenshot path (or `RAZOR_BENCH_OUT`).

use super::pages::Page;
use eframe::egui::{self, ColorImage};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Default)]
pub struct ShotPlan {
    pub path: Option<PathBuf>,
    pub page: Option<Page>,
    pub project: Option<PathBuf>,
    pub demo: Option<usize>,
    pub playhead: Option<f64>,
    pub pps: Option<f64>,
    pub select: bool,
    pub safe: bool,
    pub drag: Option<String>,
    pub tool: Option<String>,
    pub bench: Option<u32>,
    pub bench_out: Option<PathBuf>,
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

impl ShotPlan {
    pub fn from_env() -> Option<ShotPlan> {
        let path = env("RAZOR_SHOT").map(PathBuf::from);
        let bench = env("RAZOR_BENCH").and_then(|v| v.parse().ok());
        if path.is_none() && bench.is_none() {
            return None;
        }
        Some(ShotPlan {
            path,
            page: env("RAZOR_SHOT_PAGE").and_then(|p| Page::from_key(&p)),
            project: env("RAZOR_SHOT_PROJECT").map(PathBuf::from),
            demo: env("RAZOR_SHOT_DEMO").and_then(|v| v.parse().ok()),
            playhead: env("RAZOR_SHOT_PLAYHEAD").and_then(|v| v.parse().ok()),
            pps: env("RAZOR_SHOT_PPS").and_then(|v| v.parse().ok()),
            select: env("RAZOR_SHOT_SELECT").is_some(),
            safe: env("RAZOR_SHOT_SAFE").is_some(),
            drag: env("RAZOR_SHOT_DRAG"),
            tool: env("RAZOR_SHOT_TOOL"),
            bench,
            bench_out: env("RAZOR_BENCH_OUT").map(PathBuf::from),
        })
    }
}

/// Runs the shot: counts frames, asks egui for a screenshot, saves it.
pub struct Shooter {
    pub plan: ShotPlan,
    pub frame: u32,
    requested: bool,
    image: Arc<Mutex<Option<Arc<ColorImage>>>>,
    pub done: bool,
}

impl Shooter {
    pub fn new(plan: ShotPlan) -> Shooter {
        Shooter { plan, frame: 0, requested: false, image: Arc::new(Mutex::new(None)), done: false }
    }

    /// Call once per frame after drawing. `ready` says the app has finished its own setup
    /// (benchmarks done). Returns true when the app should close.
    pub fn tick(&mut self, ctx: &egui::Context, ready: bool) -> bool {
        self.frame += 1;
        ctx.request_repaint();
        let Some(path) = self.plan.path.clone() else { return ready };
        if !ready {
            return false;
        }
        if !self.requested && self.frame >= 6 {
            self.requested = true;
            let slot = self.image.clone();
            let c2 = ctx.clone();
            ctx.request_screenshot(move |img| {
                *slot.lock().unwrap() = Some(img);
                c2.request_repaint();
            });
        }
        let img = self.image.lock().unwrap().take();
        if let Some(img) = img {
            match save_png(&img, &path) {
                Ok(()) => eprintln!("Razor: screenshot saved to {}", path.display()),
                Err(e) => eprintln!("Razor: screenshot failed: {e}"),
            }
            self.done = true;
            return true;
        }
        false
    }
}

pub fn save_png(img: &ColorImage, path: &Path) -> Result<(), String> {
    let [w, h] = img.size;
    let mut bytes = Vec::with_capacity(w * h * 4);
    for c in &img.pixels {
        bytes.extend_from_slice(&c.to_array());
    }
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    image::save_buffer(path, &bytes, w as u32, h as u32, image::ExtendedColorType::Rgba8).map_err(|e| e.to_string())
}

/// Frame time statistics for one benchmark phase.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub name: String,
    pub timeline_ms: Vec<f32>,
    pub ui_ms: Vec<f32>,
    pub frame_ms: Vec<f32>,
}

fn summarize(v: &[f32]) -> String {
    if v.is_empty() {
        return "n/a".into();
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let mean = s.iter().sum::<f32>() / s.len() as f32;
    let p95 = s[((s.len() as f32 * 0.95) as usize).min(s.len() - 1)];
    let max = s[s.len() - 1];
    format!("mean {mean:.2}  p95 {p95:.2}  max {max:.2}")
}

impl Stats {
    pub fn report(&self) -> String {
        format!(
            "{}\n  timeline widget ms: {}\n  whole UI ms:        {}\n  frame CPU ms:       {}\n",
            self.name,
            summarize(&self.timeline_ms),
            summarize(&self.ui_ms),
            summarize(&self.frame_ms)
        )
    }
}
