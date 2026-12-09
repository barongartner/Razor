//! Headless GPU harness for razor-fx-extra: open the GPU (lavapipe works), build procedural
//! test scenes, run passes, read back, save PNGs and contact sheets to target/fx-extra-sheets.

#![allow(dead_code)]

use razor_core::registry;
use razor_core::{EffectId, Rate, ResolvedEffect, Time, Value};
use razor_gpu::{wgpu, Frame, GeneratorPass, Gpu, PassCtx, TexturePool, TransitionPass, VideoPass};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

/// target/fx-extra-sheets (or $CARGO_TARGET_DIR/fx-extra-sheets).
pub fn dir() -> PathBuf {
    let base = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    let d = base.join("fx-extra-sheets");
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn path(name: &str) -> PathBuf {
    dir().join(name)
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


// ---- procedural test scenes (normalized coordinates, so any size draws the same picture) ----

fn h2(x: u32, y: u32, z: u32) -> f32 {
    let mut v = x.wrapping_mul(0x8da6b343) ^ y.wrapping_mul(0xd8163841) ^ z.wrapping_mul(0xcb1ab31f);
    v ^= v >> 15;
    v = v.wrapping_mul(0x2c1b3c6d);
    v ^= v >> 12;
    v = v.wrapping_mul(0x297a2d39);
    v ^= v >> 15;
    v as f32 / u32::MAX as f32
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// Distance from p to the segment a-b, minus radius r (all in frame-height units).
fn capsule(p: [f32; 2], a: [f32; 2], b: [f32; 2], r: f32) -> f32 {
    let pa = [p[0] - a[0], p[1] - a[1]];
    let ba = [b[0] - a[0], b[1] - a[1]];
    let h = ((pa[0] * ba[0] + pa[1] * ba[1]) / (ba[0] * ba[0] + ba[1] * ba[1])).clamp(0.0, 1.0);
    let d = [pa[0] - ba[0] * h, pa[1] - ba[1] * h];
    (d[0] * d[0] + d[1] * d[1]).sqrt() - r
}

/// The hockey player: straight color and coverage at (x, y) in frame-height units, frame
/// width `aw` in the same units. `px` is one pixel in those units, for anti-aliasing.
fn player(x: f32, y: f32, aw: f32, px: f32) -> ([f32; 3], f32) {
    let cx = aw * 0.5;
    let p = [x - cx, y];
    let cov = |d: f32| (0.5 - d / px).clamp(0.0, 1.0);
    let jersey = [0.78, 0.1, 0.13];
    let navy = [0.06, 0.08, 0.2];
    let mut col = [0.0f32; 3];
    let mut a = 0.0f32;
    let mut over = |c: [f32; 3], k: f32| {
        col = mix3(col, c, k);
        a = a + (1.0 - a) * k;
    };
    // Stick, behind the body.
    let ds = capsule(p, [0.07, 0.6], [0.14, 0.86], 0.006).min(capsule(p, [0.14, 0.86], [0.2, 0.865], 0.008));
    over([0.08, 0.07, 0.06], cov(ds));
    // Legs and skates.
    for (s, lean) in [(-1.0f32, 0.0f32), (1.0, 0.02)] {
        let dl = capsule(p, [s * 0.035, 0.64], [s * 0.05 + lean, 0.8], 0.028);
        over([0.92, 0.92, 0.94], cov(dl));
        let dk = capsule(p, [s * 0.05 + lean, 0.79], [s * 0.05 + lean, 0.835], 0.026);
        over(navy, cov(dk));
        let db = capsule(p, [s * 0.05 + lean - 0.02, 0.86], [s * 0.05 + lean + 0.045, 0.86], 0.01);
        over([0.05, 0.05, 0.06], cov(db));
    }
    // Pants.
    let dp = capsule(p, [-0.03, 0.6], [0.03, 0.6], 0.05);
    over(navy, cov(dp));
    // Torso with shading, stripes and a number.
    let dt = capsule(p, [0.0, 0.44], [0.0, 0.56], 0.075);
    let shade = 0.75 + 0.35 * (1.0 - ((p[0] + 0.03) / 0.09).abs()).clamp(0.0, 1.0);
    let mut jc = jersey.map(|v| v * shade);
    if (p[1] - 0.535).abs() < 0.012 || (p[1] - 0.565).abs() < 0.006 {
        jc = [0.95, 0.95, 0.95];
    }
    let num = capsule(p, [-0.025, 0.465], [0.025, 0.465], 0.008).min(capsule(p, [0.025, 0.465], [-0.01, 0.52], 0.008));
    if num < 0.0 {
        jc = [0.97, 0.97, 0.97];
    }
    over(jc, cov(dt));
    // Arms.
    for s in [-1.0f32, 1.0] {
        let da = capsule(p, [s * 0.07, 0.42], [s * 0.1 + 0.02, 0.53], 0.026);
        over(jersey.map(|v| v * 0.85), cov(da));
        let dg = capsule(p, [s * 0.1 + 0.02, 0.54], [s * 0.1 + 0.03, 0.56], 0.022);
        over(navy, cov(dg));
    }
    // Helmet with a highlight and a visor.
    let dh = ((p[0]).powi(2) + (p[1] - 0.36).powi(2)).sqrt() - 0.045;
    let hl = (1.0 - (((p[0] + 0.015).powi(2) + (p[1] - 0.345).powi(2)).sqrt() / 0.03)).clamp(0.0, 1.0);
    over(mix3(navy, [0.6, 0.65, 0.8], hl * 0.8), cov(dh));
    let dv = capsule(p, [-0.03, 0.372], [0.035, 0.372], 0.009);
    over([0.15, 0.25, 0.32], cov(dv.max(dh)));
    (col, a)
}

/// Night arena: stands and crowd, rafter lights, boards with ads, ice with lines and
/// reflections, and the player.
pub fn arena(w: u32, h: u32) -> Img {
    let mut img = Img::new(w, h);
    let aw = w as f32 / h as f32;
    let px = 1.0 / h as f32;
    let lights = [0.08f32, 0.3, 0.52, 0.74, 0.95];
    for yy in 0..h {
        for xx in 0..w {
            let (x, y) = ((xx as f32 + 0.5) * px, (yy as f32 + 0.5) * px);
            let u = x / aw;
            let mut c;
            if y < 0.38 {
                // Stands: gradient plus a crowd of colored dots.
                c = mix3([0.03, 0.04, 0.1], [0.1, 0.12, 0.22], y / 0.38);
                if y > 0.12 {
                    let cs = 0.012;
                    let (ci, cj) = ((x / cs) as u32, (y / cs) as u32);
                    let hc = h2(ci, cj, 1);
                    let dx = x / cs - ci as f32 - 0.5;
                    let dy = y / cs - cj as f32 - 0.5;
                    let d = (dx * dx + dy * dy).sqrt();
                    let pal = [[0.8, 0.15, 0.15], [0.9, 0.85, 0.8], [0.15, 0.25, 0.6], [0.9, 0.75, 0.2], [0.3, 0.3, 0.35]];
                    let k = (0.45 - d).clamp(0.0, 0.1) * 10.0 * (0.4 + 0.6 * (y - 0.12) / 0.26);
                    c = mix3(c, pal[(hc * 5.0) as usize % 5].map(|v| v * (0.5 + 0.5 * h2(ci, cj, 2))), k);
                }
            } else if y < 0.44 {
                // Boards with ad panels.
                c = [0.93, 0.93, 0.95];
                let seg = (u * 7.0) as u32;
                if y > 0.395 && y < 0.428 {
                    let ads = [[0.85, 0.12, 0.12], [0.98, 0.8, 0.1], [0.1, 0.35, 0.8], [0.1, 0.6, 0.3]];
                    if h2(seg, 3, 3) > 0.3 && (u * 7.0).fract() > 0.08 && (u * 7.0).fract() < 0.92 {
                        c = ads[(h2(seg, 4, 4) * 4.0) as usize % 4];
                    }
                }
                if y > 0.435 {
                    c = [0.95, 0.8, 0.1];
                }
            } else {
                // Ice.
                c = mix3([0.78, 0.84, 0.92], [0.92, 0.95, 0.98], ((y - 0.44) / 0.56).clamp(0.0, 1.0));
                let scratch = h2((x / 0.003) as u32, (y / 0.0006) as u32, 9);
                c = c.map(|v| v - 0.04 * scratch);
                if (y - 0.6).abs() < 0.006 {
                    c = [0.12, 0.25, 0.72];
                }
                if (y - 0.75).abs() < 0.005 {
                    c = [0.82, 0.12, 0.15];
                }
                // Light reflections.
                for &lu in &lights {
                    let d = (u - lu).abs() * aw;
                    let r = (-d / 0.02).exp() * (-(y - 0.44) / 0.25).exp() * 0.35;
                    c = c.map(|v| v + r);
                }
            }
            // Rafter lights with glow.
            for &lu in &lights {
                let d = (((u - lu) * aw).powi(2) + (y - 0.07).powi(2)).sqrt();
                let core = (0.5 - (d - 0.014) / px).clamp(0.0, 1.0);
                let glow = (-d / 0.05).exp() * 0.5;
                c = mix3(c.map(|v| v + glow * if y < 0.38 { 1.0 } else { 0.0 }), [1.0, 0.97, 0.9], core);
            }
            let (pc, pa) = player(x, y, aw, px);
            c = mix3(c, pc, pa);
            img.set(xx, yy, [c[0].clamp(0.0, 1.0), c[1].clamp(0.0, 1.0), c[2].clamp(0.0, 1.0), 1.0]);
        }
    }
    img
}

/// Sunset over hills and a lake: the "next shot" for transitions.
pub fn sunset(w: u32, h: u32) -> Img {
    let mut img = Img::new(w, h);
    let aw = w as f32 / h as f32;
    let px = 1.0 / h as f32;
    for yy in 0..h {
        for xx in 0..w {
            let (x, y) = ((xx as f32 + 0.5) * px, (yy as f32 + 0.5) * px);
            let u = x / aw;
            let sky = |y: f32| {
                if y < 0.35 {
                    mix3([0.14, 0.08, 0.3], [0.75, 0.25, 0.35], smooth(0.0, 0.35, y))
                } else {
                    mix3([0.75, 0.25, 0.35], [1.0, 0.62, 0.25], smooth(0.35, 0.62, y))
                }
            };
            let sun = |x: f32, y: f32| {
                let d = ((x - aw * 0.62).powi(2) + (y - 0.5).powi(2)).sqrt();
                ((0.5 - (d - 0.06) / px).clamp(0.0, 1.0), (-d / 0.12).exp() * 0.45)
            };
            let ridge1 = 0.56 + 0.03 * (u * 9.0).sin() + 0.02 * (u * 23.0 + 1.0).sin();
            let ridge2 = 0.6 + 0.025 * (u * 5.0 + 2.0).sin() + 0.012 * (u * 31.0).sin();
            let mut c;
            if y < 0.66 {
                c = sky(y);
                let (core, glow) = sun(x, y);
                c = c.map(|v| v + glow);
                c = mix3(c, [1.0, 0.92, 0.65], core);
                if y > ridge1 {
                    c = mix3([0.3, 0.12, 0.3], c, 0.25);
                }
                if y > ridge2 {
                    c = [0.12, 0.05, 0.16];
                }
            } else {
                // Lake: the sky mirrored, darker, with ripples.
                let my = 0.66 - (y - 0.66) * 1.2;
                let rip = (y * 420.0 + (u * 13.0).sin() * 3.0).sin() * 0.004 * (y - 0.6) * 10.0;
                c = sky(my.max(0.0)).map(|v| v * 0.6);
                let (core, glow) = sun(x + rip, my);
                c = c.map(|v| v + glow * 0.7);
                c = mix3(c, [0.95, 0.75, 0.45], core * 0.8 * (0.5 + 0.5 * (y * 900.0).sin().abs()));
                c = mix3(c, [0.05, 0.03, 0.08], smooth(0.8, 1.0, y) * 0.6);
            }
            img.set(xx, yy, [c[0].clamp(0.0, 1.0), c[1].clamp(0.0, 1.0), c[2].clamp(0.0, 1.0), 1.0]);
        }
    }
    img
}

/// The player alone on transparent (premultiplied), like an AI cutout.
pub fn cutout(w: u32, h: u32) -> Img {
    let mut img = Img::new(w, h);
    let aw = w as f32 / h as f32;
    let px = 1.0 / h as f32;
    for yy in 0..h {
        for xx in 0..w {
            let (pc, pa) = player((xx as f32 + 0.5) * px, (yy as f32 + 0.5) * px, aw, px);
            img.set(xx, yy, [pc[0] * pa, pc[1] * pa, pc[2] * pa, pa]);
        }
    }
    img
}

// ---- GPU environment ----

pub struct Env {
    pub gpu: Gpu,
    pub passes: Vec<Box<dyn VideoPass>>,
    pub trans: Vec<Box<dyn TransitionPass>>,
    pub gens: Vec<Box<dyn GeneratorPass>>,
    by_kind: HashMap<&'static str, usize>,
    pub pool: TexturePool,
    /// The picture rect passes get (`PassCtx::frame`); zero means the whole frame.
    pub frame: [f32; 4],
}

impl Env {
    pub fn new() -> Env {
        let gpu = razor_gpu::open(std::env::var("RAZOR_BACKEND").ok().as_deref()).expect("open gpu");
        eprintln!("GPU: {} ({:?})", gpu.adapter_info.name, gpu.adapter_info.backend);
        let passes = razor_fx_extra::passes(&gpu);
        let mut by_kind = HashMap::new();
        for (i, p) in passes.iter().enumerate() {
            for k in p.kinds() {
                by_kind.insert(*k, i);
            }
        }
        Env { trans: razor_fx_extra::transitions(&gpu), gens: razor_fx_extra::generators(&gpu), gpu, passes, by_kind, pool: TexturePool::default(), frame: [0.0; 4] }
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
            let mut ctx = PassCtx { gpu: &self.gpu, encoder: &mut enc, width: w, height: h, scale, local, rate: Rate::FPS_30, pool: &mut self.pool, frame: self.frame };
            f(&mut ctx);
        }
        self.gpu.queue.submit([enc.finish()]);
    }

    pub fn effect_at(&mut self, e: &ResolvedEffect, input: &Frame, scale: f32, local: Time) -> Img {
        let out = Frame::new(&self.gpu, input.width, input.height, "test output");
        let i = *self.by_kind.get(e.kind.as_str()).unwrap_or_else(|| panic!("no pass for {}", e.kind));
        let passes = std::mem::take(&mut self.passes);
        self.ctx_run(input.width, input.height, scale, local, |ctx| passes[i].apply(ctx, e, input, &out).unwrap());
        self.passes = passes;
        self.read(&out)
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

    /// Wall-clock milliseconds per run of `f`, averaged over `n` (after one warm-up run).
    pub fn time_runs(&mut self, w: u32, h: u32, n: u32, mut f: impl FnMut(&mut PassCtx)) -> f64 {
        self.ctx_run(w, h, 1.0, Time::from_secs(0.5), &mut f);
        self.gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let t0 = std::time::Instant::now();
        for _ in 0..n {
            self.ctx_run(w, h, 1.0, Time::from_secs(0.5), &mut f);
            self.gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
        t0.elapsed().as_secs_f64() * 1000.0 / n as f64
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
        let params = tparams(kind, &[]);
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
        assert!(d.param_desc(k).is_some(), "{kind} has no param {k}");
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

pub fn int(v: i64) -> Value {
    Value::Int(v)
}

pub fn ch(s: &str) -> Value {
    Value::Choice(s.to_string())
}

pub fn txt(s: &str) -> Value {
    Value::Text(s.to_string())
}

pub fn on(b: bool) -> Value {
    Value::Bool(b)
}

pub fn has_nan(img: &Img) -> bool {
    img.px.iter().any(|p| p.iter().any(|v| !v.is_finite()))
}

/// Premultiplied output must keep color within alpha (small f16 slack) and alpha in 0..1.
pub fn premul_ok(img: &Img) -> bool {
    img.px.iter().all(|p| p[3] >= -0.002 && p[3] <= 1.002 && p[0] >= -0.002 && p[1] >= -0.002 && p[2] >= -0.002)
}
