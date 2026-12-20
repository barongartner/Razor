//! Screenshot and benchmark modes, for checking the look and the speed without a person at the
//! keyboard.
//!
//! - `RAZOR_SHOT=<png>` opens, renders a few frames, saves a screenshot and exits.
//!   `RAZOR_SHOT_PAGE=media|cut|edit|color|audio|export`, `RAZOR_SHOT_PROJECT=<file.razorproj>` or
//!   `RAZOR_SHOT_DEMO=<cuts>` (build the demo edit), `RAZOR_SHOT_PLAYHEAD=<secs>`,
//!   `RAZOR_SHOT_PPS=<pixels per second>`, `RAZOR_SHOT_SELECT=1` (select the clip under the
//!   playhead), `RAZOR_SHOT_SAFE=1`, `RAZOR_SHOT_DRAG=move|trim|drop` (freeze a drag mid-way;
//!   `drop` holds a media bin clip over V2 to show the drop preview),
//!   `RAZOR_SHOT_TOOL=<tool name>`, `RAZOR_SHOT_MENU=<File|Edit|...|Help>` (open that menu),
//!   `RAZOR_SHOT_SEARCH=<text>` (type into Help search; opens Help),
//!   `RAZOR_SHOT_SECOND=1|<panel>,<panel>` (open Window > Second Window with the page's usual
//!   panel, or move those panels there; its picture is saved beside the main one as
//!   `<name>-second.png`).
//! - `RAZOR_BENCH=<frames per phase>` runs scripted zoom sweeps, a scroll, a clip drag, a live
//!   trim, a middle-button pan and a zoom slider drag, then writes frame times next to the
//!   screenshot path (or `RAZOR_BENCH_OUT`).
//! - `RAZOR_TIMELINE_TRACE=1` logs every pan, zoom, scrub and playback frame of the timeline
//!   (gap since the last frame, playhead, cost) to stderr.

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
    pub menu: Option<String>,
    pub search: Option<String>,
    pub second: Option<String>,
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
            menu: env("RAZOR_SHOT_MENU"),
            search: env("RAZOR_SHOT_SEARCH"),
            second: env("RAZOR_SHOT_SECOND"),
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
    /// The second window's picture, when it's open.
    second_image: Option<Arc<Mutex<Option<Arc<ColorImage>>>>>,
    pub done: bool,
}

impl Shooter {
    pub fn new(plan: ShotPlan) -> Shooter {
        Shooter { plan, frame: 0, requested: false, image: Arc::new(Mutex::new(None)), second_image: None, done: false }
    }

    /// Call once per frame after drawing. `ready` says the app has finished its own setup
    /// (benchmarks done); `second` that the second window is open, so it's captured too.
    /// Returns true when the app should close.
    pub fn tick(&mut self, ctx: &egui::Context, ready: bool, second: bool) -> bool {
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
            if second {
                let slot = Arc::new(Mutex::new(None));
                self.second_image = Some(slot.clone());
                let c2 = ctx.clone();
                let cb = egui::ScreenshotCallback::new(move |img| {
                    *slot.lock().unwrap() = Some(img);
                    c2.request_repaint();
                });
                ctx.send_viewport_cmd_to(super::second::id(), egui::ViewportCommand::Screenshot(cb));
            }
        }
        // Both pictures, when the second window is open.
        let main_ready = self.image.lock().unwrap().is_some();
        let second_ready = self.second_image.as_ref().is_none_or(|s| s.lock().unwrap().is_some());
        if main_ready && second_ready {
            if let Some(img) = self.image.lock().unwrap().take() {
                match save_png(&img, &path) {
                    Ok(()) => eprintln!("Razor: screenshot saved to {}", path.display()),
                    Err(e) => eprintln!("Razor: screenshot failed: {e}"),
                }
            }
            if let Some(img) = self.second_image.as_ref().and_then(|s| s.lock().unwrap().take()) {
                let p2 = second_path(&path);
                match save_png(&img, &p2) {
                    Ok(()) => eprintln!("Razor: second window screenshot saved to {}", p2.display()),
                    Err(e) => eprintln!("Razor: second window screenshot failed: {e}"),
                }
            }
            self.done = true;
            return true;
        }
        false
    }
}

/// `shot.png` -> `shot-second.png`, beside it.
fn second_path(main: &Path) -> PathBuf {
    let stem = main.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "shot".into());
    main.with_file_name(format!("{stem}-second.png"))
}

pub fn save_png(img: &ColorImage, path: &Path) -> Result<(), String> {
    let [w, h] = img.resolution();
    let mut bytes = Vec::with_capacity(w * h * 4);
    for c in img.pixels() {
        bytes.extend_from_slice(&c.to_array());
    }
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    std::fs::write(path, encode_png(w as u32, h as u32, &bytes)).map_err(|e| e.to_string())
}

fn crc32(data: &[&[u8]]) -> u32 {
    let mut table = [0u32; 256];
    for (i, t) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *t = c;
    }
    let mut c = 0xffff_ffffu32;
    for part in data {
        for b in *part {
            c = table[((c ^ *b as u32) & 0xff) as usize] ^ (c >> 8);
        }
    }
    c ^ 0xffff_ffff
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&[kind, data]).to_be_bytes());
}

/// RGBA8 to PNG with stored (uncompressed) deflate blocks: no image crate needed, and screenshots
/// only have to be correct, not small.
pub fn encode_png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let stride = w as usize * 4;
    let mut raw = Vec::with_capacity((stride + 1) * h as usize);
    for row in rgba.chunks(stride).take(h as usize) {
        raw.push(0); // filter: none
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push(if i + 1 == blocks.len() { 1 } else { 0 });
        let len = b.len() as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for x in &raw {
        a = (a + *x as u32) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_is_well_formed() {
        let px = [255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 128];
        let png = encode_png(2, 2, &px);
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        // IEND with its fixed CRC closes the file.
        assert_eq!(&png[png.len() - 8..], &[b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82]);
        assert_eq!(crc32(&[b"IEND"]), 0xae42_6082);
        assert_eq!(u32::from_be_bytes([png[16], png[17], png[18], png[19]]), 2);
    }
}
