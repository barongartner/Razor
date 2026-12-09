//! Effects browser previews: every video effect, transition and generator rendered by the real
//! compositor (razor-render with razor-fx, razor-fx-extra and razor-color) on a sample picture
//! drawn here in code, so there's no file to ship or lose. Each preview is a strip of
//! `PREVIEW_FRAMES` frames over `PREVIEW_SPAN_SECS` of item time (transitions: over their
//! progress); the browser shows the middle frame and plays the strip on hover.
//!
//! One worker thread with its own `Renderer` renders on request, newest request first, so the
//! rows on screen come first. Strips are cached in memory as egui textures and on disk as PNGs
//! under `<cache>/fx-previews/`, keyed by the executable's build time and each effect's
//! defaults: a rebuilt Razor or a changed default renders again, anything else loads the PNG.

use crate::panels::fx_catalog::{self, PREVIEW_FRAMES, PREVIEW_H, PREVIEW_SPAN_SECS, PREVIEW_W, Preview, Sample};
use crate::panels::hooks::{EffectPreviews, Strip};
use eframe::egui;
use parking_lot::Mutex;
use razor_core::registry::{self, EffectDescriptor};
use razor_core::{EffectId, FrameBlend, FrameGraph, ItemId, Layer, LayerSource, MediaId, Rate, ResolvedEffect, Rgba, Time, TrackId, Value};
use razor_gpu::{Frame, Gpu};
use razor_render::{CpuFrame, FrameSources, Renderer, Uploader};
use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

/// Bump when the sample picture or the way previews are framed changes.
const SAMPLE_REV: u32 = 1;
/// Sample picture size (the canvas is 1920x1080; the compositor fits the sample into it).
const SAMPLE_W: u32 = 640;
const SAMPLE_H: u32 = 360;
/// Canvas the previews are composed on: full HD, so pixel parameters keep their proportions
/// (the compositor scales them by preview width / canvas width).
const CANVAS: (u32, u32) = (1920, 1080);

const SCENE: MediaId = MediaId(1);
const CUTOUT: MediaId = MediaId(2);
const SCENE_B: MediaId = MediaId(3);

enum State {
    Pending,
    Ready(egui::TextureHandle),
    Failed,
}

/// Cheap to clone; clones share the cache and the worker.
#[derive(Clone)]
pub struct Previews {
    inner: Arc<Mutex<HashMap<&'static str, State>>>,
    tx: Sender<&'static str>,
}

impl Previews {
    pub fn new(gpu: &Gpu, ctx: egui::Context, cache: PathBuf) -> Previews {
        let inner: Arc<Mutex<HashMap<&'static str, State>>> = Arc::default();
        let (tx, rx) = channel::<&'static str>();
        let (gpu, i2) = (gpu.clone(), inner.clone());
        let _ = std::thread::Builder::new().name("razor-fx-previews".into()).spawn(move || worker(gpu, ctx, cache_dir(&cache), rx, i2));
        Previews { inner, tx }
    }
}

impl EffectPreviews for Previews {
    fn preview(&self, id: &'static str) -> Strip {
        let mut g = self.inner.lock();
        match g.get(id) {
            Some(State::Ready(h)) => Strip::Ready { texture: h.id(), frames: PREVIEW_FRAMES },
            Some(State::Pending) => Strip::Pending,
            Some(State::Failed) => Strip::Unavailable,
            None => {
                let visual = fx_catalog::entry(id).map(|e| e.preview != Preview::None).unwrap_or(false);
                if !visual || registry::get(id).is_none() {
                    g.insert(id, State::Failed);
                    return Strip::Unavailable;
                }
                g.insert(id, State::Pending);
                let _ = self.tx.send(id);
                Strip::Pending
            }
        }
    }
}

/// `<cache>/fx-previews/<build>`: one folder per Razor build, so a rebuilt shader never shows
/// a stale preview. Older build folders are removed.
fn cache_dir(cache: &std::path::Path) -> PathBuf {
    let stamp = std::env::current_exe()
        .and_then(std::fs::metadata)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let root = cache.join("fx-previews");
    let name = format!("r{SAMPLE_REV}-{stamp}");
    if let Ok(rd) = std::fs::read_dir(&root) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy() != name.as_str() {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    root.join(name)
}

/// File name for an effect's strip: its id plus a hash of what goes into the render.
fn file_name(d: &EffectDescriptor) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{:?}{:?}", params_for(d), fx_catalog::entry(d.id).map(|e| e.preview)).hash(&mut h);
    format!("{}-{:016x}.png", d.id, h.finish())
}

fn worker(gpu: Gpu, ctx: egui::Context, dir: PathBuf, rx: Receiver<&'static str>, inner: Arc<Mutex<HashMap<&'static str, State>>>) {
    let _ = std::fs::create_dir_all(&dir);
    let mut r: Option<Studio> = None;
    let mut queue: Vec<&'static str> = Vec::new();
    loop {
        // Newest request first: the rows the user is looking at now.
        match rx.recv() {
            Ok(id) => queue.push(id),
            Err(_) => return,
        }
        while let Ok(id) = rx.try_recv() {
            queue.push(id);
        }
        while let Some(id) = queue.pop() {
            while let Ok(more) = rx.try_recv() {
                queue.push(more);
            }
            let Some(d) = registry::get(id) else { continue };
            let path = dir.join(file_name(d));
            let strip = match image::open(&path) {
                Ok(img) => Some(img.to_rgba8()),
                Err(_) => {
                    let studio = r.get_or_insert_with(|| Studio::new(&gpu));
                    match studio.strip(d) {
                        Ok(img) => {
                            let _ = img.save(&path);
                            Some(img)
                        }
                        Err(e) => {
                            eprintln!("Razor: preview of {id} failed: {e:#}");
                            None
                        }
                    }
                }
            };
            let st = match strip {
                Some(img) => {
                    let ci = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
                    State::Ready(ctx.load_texture(format!("fx-preview-{id}"), ci, egui::TextureOptions::LINEAR))
                }
                None => State::Failed,
            };
            inner.lock().insert(id, st);
            ctx.request_repaint();
        }
    }
}

/// Default params with the catalog's preview tweaks on top.
fn params_for(d: &EffectDescriptor) -> BTreeMap<String, Value> {
    let mut p: BTreeMap<String, Value> = d.params.iter().map(|p| (p.name.to_string(), p.default.clone())).collect();
    for (k, v) in fx_catalog::preview_params(d.id) {
        p.insert(k.to_string(), v);
    }
    p
}

/// The renderer and the uploaded samples.
pub struct Studio {
    r: Renderer,
    samples: Samples,
}

struct Samples(Vec<(MediaId, Frame)>);

impl FrameSources for Samples {
    fn frame(&self, media: MediaId, _: Time) -> Option<&Frame> {
        self.0.iter().find(|(m, _)| *m == media).map(|(_, f)| f)
    }
}

impl Studio {
    pub fn new(gpu: &Gpu) -> Studio {
        let mut r = super::render::new_renderer(gpu);
        let mut up = Uploader::new(gpu);
        let mut samples = Vec::new();
        for (id, px) in [(SCENE, sample(Variant::Scene)), (CUTOUT, sample(Variant::Cutout)), (SCENE_B, sample(Variant::Night))] {
            let cf = CpuFrame::rgba(SAMPLE_W, SAMPLE_H, &px);
            let f = r.media_frame(SAMPLE_W, SAMPLE_H, Uploader::target_format(&cf));
            match up.upload_into(gpu, &cf, &f) {
                Ok(()) => samples.push((id, f)),
                Err(e) => eprintln!("Razor: preview sample upload failed: {e:#}"),
            }
        }
        Studio { r, samples: Samples(samples) }
    }

    /// The preview strip for one registry entry: `PREVIEW_FRAMES` frames side by side.
    pub fn strip(&mut self, d: &EffectDescriptor) -> anyhow::Result<image::RgbaImage> {
        let entry = fx_catalog::entry(d.id).ok_or_else(|| anyhow::anyhow!("{} has no browser entry", d.id))?;
        let mut out = image::RgbaImage::new(PREVIEW_W * PREVIEW_FRAMES, PREVIEW_H);
        for i in 0..PREVIEW_FRAMES {
            let g = graph(d, entry.preview, i)?;
            let f = self.r.render(&g, &self.samples, PREVIEW_W, PREVIEW_H, PREVIEW_W as f32 / CANVAS.0 as f32)?;
            let px = self.r.read_rgba8(&f);
            self.r.recycle(f);
            let px = px?;
            let img = image::RgbaImage::from_raw(PREVIEW_W, PREVIEW_H, px).ok_or_else(|| anyhow::anyhow!("short readback"))?;
            image::imageops::replace(&mut out, &img, (i * PREVIEW_W) as i64, 0);
        }
        Ok(out)
    }
}

/// Item time of frame `i` (frames sit in the middle of equal slices of the span).
fn frame_time(i: u32) -> Time {
    Time::from_secs(PREVIEW_SPAN_SECS * i as f64 / PREVIEW_FRAMES as f64)
}

/// Transition progress of frame `i`: never quite 0 or 1, so every frame shows the move.
fn frame_progress(i: u32) -> f64 {
    (i as f64 + 0.5) / PREVIEW_FRAMES as f64
}

fn media_layer(item: u64, media: MediaId, local: Time, effects: Vec<ResolvedEffect>) -> Layer {
    Layer {
        item: ItemId(item),
        track: TrackId(1),
        local,
        duration: Time::from_secs(PREVIEW_SPAN_SECS),
        source: LayerSource::Media { media, time: Time::ZERO, blend: FrameBlend::Nearest, rate: 1.0 },
        effects,
    }
}

/// Gray checkerboard under every preview, so transparency (keys, cutouts) reads as such.
fn checker() -> Layer {
    let mut params = BTreeMap::new();
    params.insert("size".to_string(), Value::Float(90.0));
    params.insert("color_a".to_string(), Value::Color(Rgba::rgb(0.30, 0.31, 0.34)));
    params.insert("color_b".to_string(), Value::Color(Rgba::rgb(0.20, 0.21, 0.23)));
    params.insert("center".to_string(), Value::Vec2([0.5, 0.5]));
    Layer {
        item: ItemId(9),
        track: TrackId(0),
        local: Time::ZERO,
        duration: Time::from_secs(PREVIEW_SPAN_SECS),
        source: LayerSource::Generator { effect: ResolvedEffect { id: EffectId(9), kind: "razor.gen.checkerboard".into(), params, mask: None } },
        effects: Vec::new(),
    }
}

/// The frame graph for frame `i` of an entry's preview.
pub fn graph(d: &EffectDescriptor, preview: Preview, i: u32) -> anyhow::Result<FrameGraph> {
    let fx = ResolvedEffect { id: EffectId(100), kind: d.id.to_string(), params: params_for(d), mask: None };
    let t = frame_time(i);
    let top = match preview {
        Preview::Effect(s) => media_layer(10, if s == Sample::Cutout { CUTOUT } else { SCENE }, t, vec![fx]),
        Preview::Transition => {
            let p = frame_progress(i);
            Layer {
                item: ItemId(10),
                track: TrackId(1),
                local: Time::from_secs(p),
                duration: Time::from_secs(1.0),
                source: LayerSource::Transition {
                    kind: d.id.to_string(),
                    progress: p,
                    params: fx.params,
                    from: Some(Box::new(media_layer(11, SCENE, Time::ZERO, Vec::new()))),
                    to: Some(Box::new(media_layer(12, SCENE_B, Time::ZERO, Vec::new()))),
                },
                effects: Vec::new(),
            }
        }
        Preview::Generator => Layer { item: ItemId(10), track: TrackId(1), local: t, duration: Time::from_secs(PREVIEW_SPAN_SECS), source: LayerSource::Generator { effect: fx }, effects: Vec::new() },
        Preview::None => anyhow::bail!("{} has no preview", d.id),
    };
    Ok(FrameGraph { width: CANVAS.0, height: CANVAS.1, rate: Rate::FPS_30, time: t, background: Rgba::BLACK, layers: vec![checker(), top], captions: Vec::new() })
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Variant {
    /// Sunset: sky, sun, hills, a striped ball on a post, a green-screen card, fine bars.
    Scene,
    /// The ball and post alone on transparency.
    Cutout,
    /// The incoming shot of transition previews: night sky, moon, blue hills, a yellow kite.
    Night,
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// Straight-alpha over.
fn over(dst: &mut [f32; 4], c: [f32; 3], a: f32) {
    let out_a = a + dst[3] * (1.0 - a);
    if out_a <= 0.0 {
        return;
    }
    for k in 0..3 {
        dst[k] = (c[k] * a + dst[k] * dst[3] * (1.0 - a)) / out_a;
    }
    dst[3] = out_a;
}

/// A sample picture, straight-alpha RGBA8, `SAMPLE_W` x `SAMPLE_H`. Colors are 0..1 sRGB.
fn sample(v: Variant) -> Vec<u8> {
    let (w, h) = (SAMPLE_W as usize, SAMPLE_H as usize);
    let mut out = vec![0u8; w * h * 4];
    let aspect = w as f32 / h as f32;
    let px = 1.0 / h as f32;
    for y in 0..h {
        for x in 0..w {
            let u = (x as f32 + 0.5) / w as f32;
            let vv = (y as f32 + 0.5) / h as f32;
            // Distances in picture heights, so circles are round.
            let dist = |cx: f32, cy: f32| (((u - cx) * aspect).powi(2) + (vv - cy).powi(2)).sqrt();
            let mut c = [0.0f32, 0.0, 0.0, 0.0];
            if v != Variant::Cutout {
                let night = v == Variant::Night;
                // Sky.
                let (top, horizon) = if night { ([0.03, 0.05, 0.16], [0.16, 0.30, 0.52]) } else { ([0.12, 0.24, 0.55], [0.98, 0.63, 0.35]) };
                c = { let s = mix(top, horizon, smooth(0.0, 0.62, vv)); [s[0], s[1], s[2], 1.0] };
                // Sun or moon, with a soft halo.
                let (sx, sy, sr) = if night { (0.25, 0.24, 0.06) } else { (0.72, 0.30, 0.075) };
                let ds = dist(sx, sy);
                let halo = (1.0 - smooth(sr, sr * 3.5, ds)) * 0.35;
                over(&mut c, if night { [0.75, 0.82, 1.0] } else { [1.0, 0.85, 0.55] }, halo);
                over(&mut c, if night { [0.92, 0.95, 1.0] } else { [1.0, 0.97, 0.86] }, 1.0 - smooth(sr - px, sr + px, ds));
                // Stars at night.
                if night {
                    let hsh = ((x as u32).wrapping_mul(73856093) ^ (y as u32).wrapping_mul(19349663)) % 997;
                    if hsh == 0 && vv < 0.55 {
                        c = [1.0, 1.0, 1.0, 1.0];
                    }
                }
                // Two rows of hills.
                let far = 0.60 + 0.04 * (u * 9.0 + 1.0).sin() + 0.02 * (u * 23.0).sin();
                let near = 0.70 + 0.05 * (u * 5.0 + 2.5).sin();
                let (far_c, near_c) = if night { ([0.10, 0.16, 0.30], [0.05, 0.09, 0.18]) } else { ([0.33, 0.40, 0.30], [0.14, 0.30, 0.15]) };
                over(&mut c, far_c, smooth(far - px, far + px, vv));
                over(&mut c, mix(near_c, [near_c[0] * 0.6, near_c[1] * 0.6, near_c[2] * 0.6], smooth(near, 1.0, vv)), smooth(near - px, near + px, vv));
                if !night {
                    // Green-screen card (the Chroma Key default color) on the right.
                    let inside = smooth(0.80 - px, 0.80 + px, u) * (1.0 - smooth(0.96 - px, 0.96 + px, u)) * smooth(0.66 - px, 0.66 + px, vv) * (1.0 - smooth(0.93 - px, 0.93 + px, vv));
                    over(&mut c, [0.0, 177.0 / 255.0, 64.0 / 255.0], inside);
                    // Fine black and white bars bottom left (sharpen, mosaic, halftone detail).
                    if (0.04..0.30).contains(&u) && (0.86..0.95).contains(&vv) {
                        let bar = if (x / 3) % 2 == 0 { [0.95, 0.95, 0.95] } else { [0.05, 0.05, 0.05] };
                        over(&mut c, bar, 1.0);
                    }
                }
            }
            if v == Variant::Night {
                // A yellow kite with a tail.
                let (kx, ky) = (0.68, 0.38);
                let dk = ((u - kx) * aspect).abs() + (vv - ky).abs() * 0.8;
                over(&mut c, [1.0, 0.82, 0.20], 1.0 - smooth(0.11 - px, 0.11 + px, dk));
                let tail = (vv - (ky + 0.09 + (u - kx) * 0.2 + 0.03 * ((u - kx) * 40.0).sin())).abs();
                if u > kx - 0.005 && u < kx + 0.18 {
                    over(&mut c, [0.95, 0.35, 0.35], 1.0 - smooth(0.004, 0.004 + px, tail));
                }
            } else {
                // Post, then a red and white striped ball on top (the subject; Cutout keeps
                // only these).
                let post = smooth(0.305 - px, 0.305 + px, u) * (1.0 - smooth(0.32 - px, 0.32 + px, u)) * smooth(0.55, 0.55 + px, vv) * (1.0 - smooth(0.93, 0.93 + px, vv));
                over(&mut c, [0.85, 0.85, 0.88], post);
                let (bx, by, br) = (0.3125, 0.48, 0.15);
                let db = dist(bx, by);
                let stripe = (((u - bx) * aspect + (vv - by)) * 22.0).sin() > 0.0;
                let shade = 1.0 - 0.45 * smooth(0.0, br, dist(bx - 0.04 / aspect, by - 0.05));
                let base = if stripe { [0.90, 0.16, 0.18] } else { [0.97, 0.96, 0.94] };
                over(&mut c, [base[0] * shade, base[1] * shade, base[2] * shade], 1.0 - smooth(br - px, br + px, db));
            }
            let o = (y * w + x) * 4;
            for k in 0..3 {
                out[o + k] = (c[k].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
            out[o + 3] = (c[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
    }
    out
}

/// The sample pictures as PNGs (for checking the sample itself).
#[cfg(test)]
fn sample_pngs(dir: &std::path::Path) -> anyhow::Result<()> {
    for (name, v) in [("scene", Variant::Scene), ("cutout", Variant::Cutout), ("night", Variant::Night)] {
        let img = image::RgbaImage::from_raw(SAMPLE_W, SAMPLE_H, sample(v)).ok_or_else(|| anyhow::anyhow!("size"))?;
        img.save(dir.join(format!("sample-{name}.png")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_visual_entry_builds_a_graph() {
        for d in registry::all() {
            let Some(e) = fx_catalog::entry(d.id) else { continue };
            if e.preview == Preview::None {
                continue;
            }
            for i in 0..PREVIEW_FRAMES {
                let g = graph(d, e.preview, i).unwrap();
                assert_eq!(g.layers.len(), 2, "{}", d.id);
            }
        }
    }

    #[test]
    fn samples_have_the_right_shape() {
        let s = sample(Variant::Scene);
        assert_eq!(s.len(), (SAMPLE_W * SAMPLE_H * 4) as usize);
        assert!(s.chunks(4).all(|p| p[3] == 255), "the scene is opaque");
        let c = sample(Variant::Cutout);
        let clear = c.chunks(4).filter(|p| p[3] == 0).count();
        assert!(clear > c.len() / 4 / 2, "the cutout is mostly transparent");
        assert!(c.chunks(4).any(|p| p[3] == 255));
    }

    /// Renders every preview strip on a real GPU (software Vulkan works:
    /// `RAZOR_GPU=llvmpipe`) into `RAZOR_PREVIEW_DIR` (default: a temp folder) and fails on
    /// strips that come out blank or identical to the untouched sample, which means the pass
    /// didn't run. Some effects are honestly invisible at their defaults on this sample (a LUT
    /// with no file, an identity curve, stabilize without analysis); they're listed below.
    /// `cargo test -p razor-app render_every_preview -- --ignored`
    #[test]
    #[ignore = "needs a GPU"]
    fn render_every_preview() {
        let dir = std::env::var_os("RAZOR_PREVIEW_DIR").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("razor-fx-previews"));
        std::fs::create_dir_all(&dir).unwrap();
        sample_pngs(&dir).unwrap();
        let ctx = razor_gpu::open_context(&crate::wire::gpu::options()).expect("a GPU");
        let mut studio = Studio::new(&ctx.gpu);
        // Untouched sample through the same path, to compare against.
        let plain = {
            let d = registry::get("razor.distort.transform").unwrap();
            let g = {
                let mut g = graph(d, Preview::Effect(Sample::Scene), 0).unwrap();
                g.layers[1].effects.clear();
                g
            };
            let f = studio.r.render(&g, &studio.samples, PREVIEW_W, PREVIEW_H, PREVIEW_W as f32 / CANVAS.0 as f32).unwrap();
            let px = studio.r.read_rgba8(&f).unwrap();
            studio.r.recycle(f);
            px
        };
        image::RgbaImage::from_raw(PREVIEW_W, PREVIEW_H, plain.clone()).unwrap().save(dir.join("plain.png")).unwrap();
        let invisible_at_defaults = ["razor.color.curves", "razor.color.hue_curves", "razor.color.lut", "razor.color.match", "razor.color.auto", "razor.distort.stabilize"];
        let mut bad = Vec::new();
        for d in registry::all() {
            let Some(e) = fx_catalog::entry(d.id) else { continue };
            if e.preview == Preview::None {
                continue;
            }
            let strip = match studio.strip(d) {
                Ok(s) => s,
                Err(err) => {
                    bad.push(format!("{}: {err:#}", d.id));
                    continue;
                }
            };
            strip.save(dir.join(format!("{}.png", d.id))).unwrap();
            let px = strip.as_raw();
            let first = &px[0..4];
            if px.chunks(4).all(|p| p == first) && d.id != "razor.gen.solid" {
                bad.push(format!("{}: every pixel is the same", d.id));
            }
            if matches!(e.preview, Preview::Effect(Sample::Scene)) && !invisible_at_defaults.contains(&d.id) {
                // Middle frame against the untouched sample.
                let mid = image::imageops::crop_imm(&strip, PREVIEW_W * (PREVIEW_FRAMES / 2), 0, PREVIEW_W, PREVIEW_H).to_image();
                let diff: u64 = mid.as_raw().iter().zip(&plain).map(|(a, b)| (*a as i64 - *b as i64).unsigned_abs()).sum();
                if diff < (PREVIEW_W * PREVIEW_H) as u64 / 4 {
                    bad.push(format!("{}: looks the same as the untouched sample", d.id));
                }
            }
        }
        eprintln!("previews in {}", dir.display());
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn progress_never_hits_the_ends() {
        assert!(frame_progress(0) > 0.0 && frame_progress(PREVIEW_FRAMES - 1) < 1.0);
        assert_eq!(frame_time(0), Time::ZERO);
    }
}
