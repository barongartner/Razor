//! Headless GPU harness for razor-fx: open the GPU, upload test frames, run passes, read back,
//! save PNGs and contact sheets to F:\Space\Razor\TestMedia\fx.

#![allow(dead_code)]

use razor_core::registry;
use razor_core::{EffectId, Rate, ResolvedEffect, Time, Value};
use razor_gpu::{wgpu, Frame, GeneratorPass, Gpu, PassCtx, TexturePool, TransitionPass, VideoPass};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

pub const DIR: &str = r"F:\Space\Razor\TestMedia\fx";

pub fn path(name: &str) -> PathBuf {
    PathBuf::from(DIR).join(name)
}

/// Premultiplied, gamma-encoded RGBA, row-major.
#[derive(Clone)]
pub struct Img {
    pub w: u32,
    pub h: u32,
    pub px: Vec<[f32; 4]>,
}

impl Img {
    pub fn new(w: u32, h: u32) -> Img {
        Img { w, h, px: vec![[0.0; 4]; (w * h) as usize] }
    }
    pub fn at(&self, x: u32, y: u32) -> [f32; 4] {
        self.px[(y.min(self.h - 1) * self.w + x.min(self.w - 1)) as usize]
    }
    pub fn set(&mut self, x: u32, y: u32, c: [f32; 4]) {
        let i = (y * self.w + x) as usize;
        self.px[i] = c;
    }
    /// Box downscale by an integer factor.
    pub fn shrink(&self, f: u32) -> Img {
        let (w, h) = (self.w / f, self.h / f);
        let mut o = Img::new(w, h);
        let n = (f * f) as f32;
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0.0f32; 4];
                for dy in 0..f {
                    for dx in 0..f {
                        let c = self.at(x * f + dx, y * f + dy);
                        for k in 0..4 {
                            acc[k] += c[k];
                        }
                    }
                }
                o.set(x, y, acc.map(|v| v / n));
            }
        }
        o
    }
    pub fn max_diff(&self, o: &Img) -> f32 {
        self.px.iter().zip(&o.px).map(|(a, b)| (0..4).map(|k| (a[k] - b[k]).abs()).fold(0.0, f32::max)).fold(0.0, f32::max)
    }
    pub fn mean_diff(&self, o: &Img) -> f32 {
        let s: f32 = self.px.iter().zip(&o.px).map(|(a, b)| (0..3).map(|k| (a[k] - b[k]).abs()).sum::<f32>()).sum();
        s / (self.px.len() as f32 * 3.0)
    }
}

pub fn f32_to_f16(v: f32) -> u16 {
    let x = v.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let exp = ((x >> 23) & 0xff) as i32;
    let mant = x & 0x7f_ffff;
    if exp == 255 {
        return sign | 0x7c00 | if mant != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 31 {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = (mant | 0x80_0000) >> (1 - e);
        return sign | ((m + 0x1000) >> 13) as u16;
    }
    let m = mant + 0x1000;
    if m & 0x80_0000 != 0 {
        let e = e + 1;
        if e >= 31 {
            return sign | 0x7c00;
        }
        return sign | ((e as u16) << 10);
    }
    sign | ((e as u16) << 10) | ((m >> 13) as u16)
}

pub fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((h >> 10) & 0x1f) as i32;
    let mant = (h & 0x3ff) as f32;
    let v = match exp {
        0 => mant * 2f32.powi(-24),
        31 => {
            if mant == 0.0 {
                f32::INFINITY
            } else {
                f32::NAN
            }
        }
        e => (1.0 + mant / 1024.0) * 2f32.powi(e - 15),
    };
    sign * v
}

pub fn load_png(name: &str) -> Img {
    let file = std::io::BufReader::new(std::fs::File::open(path(name)).unwrap_or_else(|e| panic!("{name}: {e}")));
    let mut dec = png::Decoder::new(file);
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().unwrap();
    let mut buf = vec![0u8; r.output_buffer_size().unwrap()];
    let info = r.next_frame(&mut buf).unwrap();
    let ch = match info.color_type {
        png::ColorType::Rgba => 4,
        png::ColorType::Rgb => 3,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Grayscale => 1,
        c => panic!("{name}: color type {c:?}"),
    };
    let mut img = Img::new(info.width, info.height);
    for y in 0..info.height {
        let row = &buf[y as usize * info.line_size..];
        for x in 0..info.width {
            let p = &row[x as usize * ch..x as usize * ch + ch];
            let v = |i: usize| p[i] as f32 / 255.0;
            let (r, g, b, a) = match ch {
                4 => (v(0), v(1), v(2), v(3)),
                3 => (v(0), v(1), v(2), 1.0),
                2 => (v(0), v(0), v(0), v(1)),
                _ => (v(0), v(0), v(0), 1.0),
            };
            img.set(x, y, [r * a, g * a, b * a, a]);
        }
    }
    img
}

/// Save, composited over a gray checkerboard so transparency shows.
pub fn save_png(name: &str, img: &Img) {
    let mut data = Vec::with_capacity((img.w * img.h * 4) as usize);
    for y in 0..img.h {
        for x in 0..img.w {
            let c = img.at(x, y);
            let bg = if ((x / 16) + (y / 16)) % 2 == 0 { 0.32 } else { 0.22 };
            let a = c[3].clamp(0.0, 1.0);
            for k in 0..3 {
                let v = c[k] + bg * (1.0 - a);
                data.push((v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            }
            data.push(255);
        }
    }
    let file = std::io::BufWriter::new(std::fs::File::create(path(name)).unwrap());
    let mut enc = png::Encoder::new(file, img.w, img.h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&data).unwrap();
}

/// Tiles (each shrunk to fit tw x th) in a grid with 6 px gutters.
pub fn save_sheet(name: &str, tiles: &[&Img], cols: usize, tw: u32, th: u32) {
    let rows = tiles.len().div_ceil(cols);
    let g = 6;
    let (w, h) = (cols as u32 * (tw + g) + g, rows as u32 * (th + g) + g);
    let mut sheet = Img::new(w, h);
    for p in sheet.px.iter_mut() {
        *p = [0.08, 0.08, 0.1, 1.0];
    }
    for (i, t) in tiles.iter().enumerate() {
        let (cx, cy) = ((i % cols) as u32, (i / cols) as u32);
        let f = (t.w / tw).max(t.h / th).max(1);
        let s = if f > 1 { t.shrink(f) } else { (*t).clone() };
        for y in 0..s.h.min(th) {
            for x in 0..s.w.min(tw) {
                let c = s.at(x, y);
                let bg = if ((x / 8) + (y / 8)) % 2 == 0 { 0.32 } else { 0.22 };
                let a = c[3].clamp(0.0, 1.0);
                let v = [c[0] + bg * (1.0 - a), c[1] + bg * (1.0 - a), c[2] + bg * (1.0 - a), 1.0];
                sheet.set(g + cx * (tw + g) + x, g + cy * (th + g) + y, v);
            }
        }
    }
    save_png(name, &sheet);
}

pub struct Env {
    pub gpu: Gpu,
    pub passes: Vec<Box<dyn VideoPass>>,
    pub trans: Vec<Box<dyn TransitionPass>>,
    pub gens: Vec<Box<dyn GeneratorPass>>,
    by_kind: HashMap<&'static str, usize>,
    pub pool: TexturePool,
    timer: Option<Timer>,
}

/// GPU timestamps around each run, when the adapter supports them inside encoders.
struct Timer {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    period_ns: f32,
}

/// Same adapter choice as `razor_gpu::open`, plus timestamp queries when available.
fn open_timed(prefer: Option<&str>) -> (Gpu, bool) {
    let backends = match prefer {
        Some("dx12") => wgpu::Backends::DX12,
        Some("vulkan") => wgpu::Backends::VULKAN,
        _ => wgpu::Backends::PRIMARY,
    };
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = backends;
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("adapter");
    let want = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    let ok = adapter.features().contains(want);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("razor-fx timing"),
        required_features: if ok { want } else { wgpu::Features::empty() },
        required_limits: wgpu::Limits::default(),
        ..Default::default()
    }))
    .expect("device");
    (Gpu { device, queue, adapter_info: std::sync::Arc::new(adapter.get_info()) }, ok)
}

impl Env {
    pub fn new() -> Env {
        let gpu = razor_gpu::open(std::env::var("RAZOR_BACKEND").ok().as_deref()).expect("open gpu");
        Env::with(gpu, false)
    }

    /// For timing: GPU timestamps around every run when the adapter has them.
    pub fn new_timed() -> Env {
        let (gpu, ts) = open_timed(std::env::var("RAZOR_BACKEND").ok().as_deref());
        Env::with(gpu, ts)
    }

    pub fn has_timestamps(&self) -> bool {
        self.timer.is_some()
    }

    fn with(gpu: Gpu, timestamps: bool) -> Env {
        eprintln!("GPU: {} ({:?})", gpu.adapter_info.name, gpu.adapter_info.backend);
        let timer = timestamps.then(|| Timer {
            set: gpu.device.create_query_set(&wgpu::QuerySetDescriptor { label: Some("timing"), ty: wgpu::QueryType::Timestamp, count: 2 }),
            resolve: gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("timing resolve"),
                size: 16,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            read: gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("timing read"),
                size: 16,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            period_ns: gpu.queue.get_timestamp_period(),
        });
        let passes = razor_fx::passes(&gpu);
        let mut by_kind = HashMap::new();
        for (i, p) in passes.iter().enumerate() {
            for k in p.kinds() {
                by_kind.insert(*k, i);
            }
        }
        Env { trans: razor_fx::transitions(&gpu), gens: razor_fx::generators(&gpu), gpu, passes, by_kind, pool: TexturePool::default(), timer }
    }

    pub fn upload(&self, img: &Img) -> Frame {
        let f = Frame::new(&self.gpu, img.w, img.h, "test input");
        let mut bytes = Vec::with_capacity(img.px.len() * 8);
        for c in &img.px {
            for v in c {
                bytes.extend_from_slice(&f32_to_f16(*v).to_le_bytes());
            }
        }
        self.gpu.queue.write_texture(
            f.texture.as_image_copy(),
            &bytes,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(img.w * 8), rows_per_image: Some(img.h) },
            wgpu::Extent3d { width: img.w, height: img.h, depth_or_array_layers: 1 },
        );
        f
    }

    pub fn read(&self, f: &Frame) -> Img {
        let row = (f.width * 8).div_ceil(256) * 256;
        let buf = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (row * f.height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.gpu.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            f.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(f.height) } },
            wgpu::Extent3d { width: f.width, height: f.height, depth_or_array_layers: 1 },
        );
        self.gpu.queue.submit([enc.finish()]);
        buf.map_async(wgpu::MapMode::Read, .., |r| r.expect("map"));
        self.gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = buf.get_mapped_range(..).unwrap();
        let mut img = Img::new(f.width, f.height);
        for y in 0..f.height {
            for x in 0..f.width {
                let o = (y * row + x * 8) as usize;
                let h = |k: usize| f16_to_f32(u16::from_le_bytes([data[o + k * 2], data[o + k * 2 + 1]]));
                img.set(x, y, [h(0), h(1), h(2), h(3)]);
            }
        }
        drop(data);
        buf.unmap();
        img
    }

    fn ctx_run(&mut self, w: u32, h: u32, scale: f32, local: Time, f: impl FnOnce(&mut PassCtx)) {
        let mut enc = self.gpu.device.create_command_encoder(&Default::default());
        {
            let mut ctx = PassCtx { gpu: &self.gpu, encoder: &mut enc, width: w, height: h, scale, local, rate: Rate::FPS_30, pool: &mut self.pool, frame: [0.0; 4] };
            f(&mut ctx);
        }
        self.gpu.queue.submit([enc.finish()]);
    }

    pub fn effect_frame(&mut self, e: &ResolvedEffect, input: &Frame, scale: f32, local: Time) -> Frame {
        let out = Frame::new(&self.gpu, input.width, input.height, "test output");
        let i = *self.by_kind.get(e.kind.as_str()).unwrap_or_else(|| panic!("no pass for {}", e.kind));
        let passes = std::mem::take(&mut self.passes);
        self.ctx_run(input.width, input.height, scale, local, |ctx| passes[i].apply(ctx, e, input, &out).unwrap());
        self.passes = passes;
        out
    }

    pub fn effect(&mut self, e: &ResolvedEffect, input: &Frame, scale: f32) -> Img {
        let f = self.effect_frame(e, input, scale, Time::ZERO);
        self.read(&f)
    }

    pub fn effect_at(&mut self, e: &ResolvedEffect, input: &Frame, scale: f32, local: Time) -> Img {
        let f = self.effect_frame(e, input, scale, local);
        self.read(&f)
    }

    pub fn transition(&mut self, kind: &str, params: &BTreeMap<String, Value>, progress: f32, from: Option<&Frame>, to: Option<&Frame>, w: u32, h: u32) -> Img {
        let out = Frame::new(&self.gpu, w, h, "test output");
        let t = std::mem::take(&mut self.trans);
        let pass = t.iter().find(|p| p.kinds().contains(&kind)).unwrap_or_else(|| panic!("no transition {kind}"));
        self.ctx_run(w, h, w as f32 / 1080.0, Time::ZERO, |ctx| pass.apply(ctx, kind, params, progress, from, to, &out).unwrap());
        self.trans = t;
        self.read(&out)
    }

    pub fn generate(&mut self, e: &ResolvedEffect, w: u32, h: u32, local: Time) -> Img {
        let out = Frame::new(&self.gpu, w, h, "test output");
        let g = std::mem::take(&mut self.gens);
        let pass = g.iter().find(|p| p.kinds().contains(&e.kind.as_str())).unwrap_or_else(|| panic!("no generator {}", e.kind));
        self.ctx_run(w, h, w as f32 / 1080.0, local, |ctx| pass.apply(ctx, e, &out).unwrap());
        self.gens = g;
        self.read(&out)
    }

    /// Milliseconds per run: the median of GPU timestamps around each run when available,
    /// else wall-clock time averaged over `n` runs. Each run is its own submission, so no single
    /// submission can trip the Windows GPU watchdog.
    pub fn time_runs(&mut self, w: u32, h: u32, n: u32, mut f: impl FnMut(&mut PassCtx)) -> f64 {
        self.ctx_run(w, h, 1.0, Time::ZERO, &mut f);
        self.gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        if self.timer.is_some() {
            let mut samples = Vec::new();
            for _ in 0..n {
                let mut enc = self.gpu.device.create_command_encoder(&Default::default());
                let t = self.timer.as_ref().unwrap();
                enc.write_timestamp(&t.set, 0);
                {
                    let mut ctx = PassCtx { gpu: &self.gpu, encoder: &mut enc, width: w, height: h, scale: 1.0, local: Time::ZERO, rate: Rate::FPS_30, pool: &mut self.pool, frame: [0.0; 4] };
                    f(&mut ctx);
                }
                let t = self.timer.as_ref().unwrap();
                enc.write_timestamp(&t.set, 1);
                enc.resolve_query_set(&t.set, 0..2, &t.resolve, 0);
                enc.copy_buffer_to_buffer(&t.resolve, 0, &t.read, 0, 16);
                self.gpu.queue.submit([enc.finish()]);
                t.read.map_async(wgpu::MapMode::Read, .., |r| r.expect("map"));
                self.gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                let v = t.read.get_mapped_range(..).unwrap();
                let a = u64::from_le_bytes(v[0..8].try_into().unwrap());
                let b = u64::from_le_bytes(v[8..16].try_into().unwrap());
                drop(v);
                t.read.unmap();
                samples.push(b.saturating_sub(a) as f64 * t.period_ns as f64 / 1.0e6);
            }
            samples.sort_by(|a, b| a.total_cmp(b));
            return samples[samples.len() / 2];
        }
        let t0 = std::time::Instant::now();
        for _ in 0..n {
            self.ctx_run(w, h, 1.0, Time::ZERO, &mut f);
        }
        self.gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        t0.elapsed().as_secs_f64() * 1000.0 / n as f64
    }

    /// GPU milliseconds of each draw one apply makes (empty without timestamp support).
    pub fn profile_effect(&mut self, e: &ResolvedEffect, input: &Frame) -> Vec<(&'static str, f64)> {
        let out = Frame::new(&self.gpu, input.width, input.height, "profile output");
        let i = self.by_kind[e.kind.as_str()];
        let passes = std::mem::take(&mut self.passes);
        let mut enc = self.gpu.device.create_command_encoder(&Default::default());
        if razor_fx::profile::start(&self.gpu) {
            {
                let mut ctx = PassCtx { gpu: &self.gpu, encoder: &mut enc, width: input.width, height: input.height, scale: 1.0, local: Time::ZERO, rate: Rate::FPS_30, pool: &mut self.pool, frame: [0.0; 4] };
                passes[i].apply(&mut ctx, e, input, &out).unwrap();
            }
            razor_fx::profile::resolve(&self.gpu, &mut enc);
        }
        self.gpu.queue.submit([enc.finish()]);
        self.passes = passes;
        razor_fx::profile::finish(&self.gpu)
    }

    /// GPU milliseconds of each draw one transition apply makes at progress 0.5.
    pub fn profile_transition(&mut self, kind: &str, from: &Frame, to: &Frame) -> Vec<(&'static str, f64)> {
        let out = Frame::new(&self.gpu, from.width, from.height, "profile output");
        let params: BTreeMap<String, Value> = registry::get(kind).unwrap().defaults().into_iter().map(|(k, p)| (k, p.value)).collect();
        let t = std::mem::take(&mut self.trans);
        let pass = t.iter().find(|p| p.kinds().contains(&kind)).unwrap();
        let mut enc = self.gpu.device.create_command_encoder(&Default::default());
        if razor_fx::profile::start(&self.gpu) {
            {
                let mut ctx = PassCtx { gpu: &self.gpu, encoder: &mut enc, width: from.width, height: from.height, scale: 1.0, local: Time::ZERO, rate: Rate::FPS_30, pool: &mut self.pool, frame: [0.0; 4] };
                pass.apply(&mut ctx, kind, &params, 0.5, Some(from), Some(to), &out).unwrap();
            }
            razor_fx::profile::resolve(&self.gpu, &mut enc);
        }
        self.gpu.queue.submit([enc.finish()]);
        self.trans = t;
        razor_fx::profile::finish(&self.gpu)
    }

    pub fn time_effect(&mut self, e: &ResolvedEffect, input: &Frame, n: u32) -> f64 {
        let out = Frame::new(&self.gpu, input.width, input.height, "timing output");
        let i = self.by_kind[e.kind.as_str()];
        let passes = std::mem::take(&mut self.passes);
        let ms = self.time_runs(input.width, input.height, n, |ctx| passes[i].apply(ctx, e, input, &out).unwrap());
        self.passes = passes;
        ms
    }

    pub fn time_transition(&mut self, kind: &str, from: &Frame, to: &Frame, n: u32) -> f64 {
        let out = Frame::new(&self.gpu, from.width, from.height, "timing output");
        let params: BTreeMap<String, Value> = registry::get(kind).unwrap().defaults().into_iter().map(|(k, p)| (k, p.value)).collect();
        let t = std::mem::take(&mut self.trans);
        let pass = t.iter().find(|p| p.kinds().contains(&kind)).unwrap();
        let ms = self.time_runs(from.width, from.height, n, |ctx| pass.apply(ctx, kind, &params, 0.5, Some(from), Some(to), &out).unwrap());
        self.trans = t;
        ms
    }

    pub fn time_generator(&mut self, e: &ResolvedEffect, w: u32, h: u32, n: u32) -> f64 {
        let out = Frame::new(&self.gpu, w, h, "timing output");
        let g = std::mem::take(&mut self.gens);
        let pass = g.iter().find(|p| p.kinds().contains(&e.kind.as_str())).unwrap();
        let ms = self.time_runs(w, h, n, |ctx| pass.apply(ctx, e, &out).unwrap());
        self.gens = g;
        ms
    }

    /// A plain texture copy of the same size: the floor every pass pays.
    pub fn time_copy(&mut self, input: &Frame, n: u32) -> f64 {
        let out = Frame::new(&self.gpu, input.width, input.height, "timing output");
        self.time_runs(input.width, input.height, n, |ctx| {
            ctx.encoder.copy_texture_to_texture(
                input.texture.as_image_copy(),
                out.texture.as_image_copy(),
                wgpu::Extent3d { width: input.width, height: input.height, depth_or_array_layers: 1 },
            )
        })
    }
}

/// Registry defaults for `kind` with some values replaced.
pub fn fx(kind: &str, set: &[(&str, Value)]) -> ResolvedEffect {
    let d = registry::get(kind).unwrap_or_else(|| panic!("{kind} not registered"));
    let mut params: BTreeMap<String, Value> = d.defaults().into_iter().map(|(k, p)| (k, p.value)).collect();
    for (k, v) in set {
        assert!(d.param_desc(k).is_some() || k.starts_with('_'), "{kind} has no param {k}");
        params.insert(k.to_string(), v.clone());
    }
    ResolvedEffect { id: EffectId(1), kind: kind.to_string(), params, mask: None }
}

pub fn tparams(kind: &str, set: &[(&str, Value)]) -> BTreeMap<String, Value> {
    fx(kind, set).params
}

pub fn fl(v: f64) -> Value {
    Value::Float(v)
}

pub fn ch(s: &str) -> Value {
    Value::Choice(s.to_string())
}

pub fn on(b: bool) -> Value {
    Value::Bool(b)
}

pub fn srgb_to_linear(x: f32) -> f32 {
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

/// Solid image.
pub fn flat(w: u32, h: u32, c: [f32; 4]) -> Img {
    Img { w, h, px: vec![[c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]]; (w * h) as usize] }
}
