//! One `VideoPass` per registered color effect. Each turns its params into a `Stage` (a uniform
//! plus the lookup textures it reads) and runs a fullscreen shader; an effect left at its defaults
//! copies the input instead (no shader, no rounding). `Kit::prepare` is shared with the fused grade
//! (fused.rs), so a fused run and the passes one by one see exactly the same uniforms.

use crate::cube::CubeLut;
use crate::looks::{LOOK_LUT_SIZE, LOOK_NAMES, apply_look, look_index};
use crate::math::*;
use crate::shared::*;
use razor_core::{Curve, ResolvedEffect, Rgba, Value, registry};
use razor_gpu::{Frame, PassCtx, VideoPass, wgpu};
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

// ---- Param access with registry defaults ---------------------------------------------------

fn default_of(kind: &str, name: &str) -> Option<&'static Value> {
    registry::get(kind)?.param_desc(name).map(|p| &p.default)
}

/// A numeric param, or its registry default when missing or not finite (a NaN from degenerate
/// keyframe math would otherwise clip the whole frame to a white or black flash).
fn num(e: &ResolvedEffect, name: &str) -> f32 {
    e.params
        .get(name)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .or_else(|| default_of(&e.kind, name).and_then(Value::as_f64))
        .unwrap_or(0.0) as f32
}

fn flag(e: &ResolvedEffect, name: &str) -> bool {
    match e.params.get(name) {
        Some(v) => v.as_bool(),
        None => default_of(&e.kind, name).map(Value::as_bool).unwrap_or(false),
    }
}

fn vec2(e: &ResolvedEffect, name: &str) -> [f64; 2] {
    e.params.get(name).map(Value::as_vec2).filter(|v| v.iter().all(|c| c.is_finite())).unwrap_or([0.0, 0.0])
}

fn curve<'a>(e: &'a ResolvedEffect, name: &str) -> &'a Curve {
    static IDENTITY: OnceLock<Curve> = OnceLock::new();
    e.params
        .get(name)
        .and_then(Value::as_curve)
        .or_else(|| default_of(&e.kind, name).and_then(Value::as_curve))
        .unwrap_or_else(|| IDENTITY.get_or_init(Curve::identity))
}

fn text<'a>(e: &'a ResolvedEffect, name: &str) -> &'a str {
    match e.params.get(name) {
        Some(v) => v.as_str(),
        None => default_of(&e.kind, name).map(Value::as_str).unwrap_or(""),
    }
}

fn color(e: &ResolvedEffect, name: &str) -> Rgba {
    match e.params.get(name) {
        Some(v) => v.as_color(),
        None => default_of(&e.kind, name).map(Value::as_color).unwrap_or(Rgba::BLACK),
    }
}

/// Output size and preview scale, the only things besides params a stage's uniform depends on.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Geom {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
}

/// A binding a stage needs besides the common three (cheap clones of wgpu handles).
#[derive(Clone)]
pub(crate) enum Owned {
    View(wgpu::TextureView),
    Sampler(wgpu::Sampler),
}

impl Owned {
    pub fn bind(&self) -> Bind<'_> {
        match self {
            Owned::View(v) => Bind::View(v),
            Owned::Sampler(s) => Bind::Sampler(s),
        }
    }
}

/// What one color effect does to a frame, ready to draw. Short-lived (built per apply), so the
/// two inline uniforms of the qualifier variant are fine.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Stage {
    /// Left at its defaults: the output is the input.
    Copy,
    /// One fullscreen draw of `shader`. `neighbors` is set when it reads other pixels of its
    /// input (creative sharpen), so a fused run can only start with it.
    Draw { shader: Shader, u: Uniform, binds: Vec<Owned>, neighbors: bool },
    /// Key, optional separable blur of the key (taps, sigma), then the grade through the matte.
    Qualifier { key: Uniform, blur: Option<(f32, f32)>, apply: Uniform },
}

impl Stage {
    fn draw(shader: Shader, u: U, binds: Vec<Owned>) -> Stage {
        Stage::Draw { shader, u: u.data, binds, neighbors: false }
    }
}

/// Everything the color passes share: pipelines and uniform ring, baked curve textures, LUT
/// files, look LUTs and qualifier mattes.
pub(crate) struct Kit {
    pub s: Arc<Shared>,
    curves: Mutex<BakeCache>,
    hue: Mutex<BakeCache>,
    luts: Mutex<LutCache>,
    looks: Vec<OnceLock<wgpu::TextureView>>,
    mattes: Mutex<Vec<Mattes>>,
}

impl Kit {
    pub fn new(s: Arc<Shared>) -> Kit {
        Kit {
            s,
            curves: Mutex::new(BakeCache::new(32)),
            hue: Mutex::new(BakeCache::new(32)),
            luts: Mutex::new(LutCache::default()),
            looks: LOOK_NAMES.iter().map(|_| OnceLock::new()).collect(),
            mattes: Mutex::new(Vec::new()),
        }
    }

    /// Turns a color effect into a stage. Errors only for an id this crate doesn't implement.
    pub fn prepare(&self, e: &ResolvedEffect, geom: Geom) -> anyhow::Result<Stage> {
        Ok(match e.kind.as_str() {
            "razor.color.basic" => self.basic(e),
            "razor.color.wheels" => self.wheels(e),
            "razor.color.curves" => self.curves(e),
            "razor.color.hue_curves" => self.hue_curves(e),
            "razor.color.lut" => self.lut(e),
            "razor.color.creative" => self.creative(e, geom),
            "razor.color.qualifier" => self.qualifier(e, geom),
            "razor.color.vignette" => self.vignette(e, geom),
            "razor.color.bw" => self.bw(e),
            "razor.color.tint" => self.tint(e),
            "razor.color.match" => self.match_color(e),
            "razor.color.auto" => self.auto(e),
            k => anyhow::bail!("razor-color has no pass for {k}"),
        })
    }

    /// Runs the qualifier's key (and blur) from `input` into a matte texture and returns it.
    pub fn key_matte(&self, encoder: &mut wgpu::CommandEncoder, input: &Frame, key: &Uniform, blur: Option<(f32, f32)>) -> wgpu::TextureView {
        let (matte, tmp) = self.mattes(input.width, input.height);
        self.s.draw(encoder, Shader::QualMatte, &input.view, &[], key, &matte);
        if let Some((taps, sigma)) = blur {
            let hu = U::new().v4(1.0, 0.0, taps, sigma);
            self.s.draw(encoder, Shader::QualBlur, &matte, &[], &hu.data, &tmp);
            let vu = U::new().v4(0.0, 1.0, taps, sigma);
            self.s.draw(encoder, Shader::QualBlur, &tmp, &[], &vu.data, &matte);
        }
        matte
    }
}

/// Gaussian sigma of the qualifier's matte blur in output pixels (blurred when >= 0.3).
fn qualifier_sigma(e: &ResolvedEffect, scale: f32) -> f32 {
    num(e, "matte_blur") * scale * 0.5
}

/// True when the effect reads pixels other than the one it writes (creative sharpen, the
/// qualifier's matte blur). Such an effect has to see its real input texture, so it can only
/// open a fused run. Vignette depends on position only and fuses anywhere.
pub(crate) fn reads_neighbors(e: &ResolvedEffect, scale: f32) -> bool {
    match e.kind.as_str() {
        "razor.color.creative" => num(e, "sharpen") > 0.0,
        "razor.color.qualifier" => qualifier_sigma(e, scale) >= 0.3,
        _ => false,
    }
}

/// Worst-case extra texture bindings an effect adds to a fused shader (the input frame and the
/// clamp sampler are shared), as (textures, samplers).
pub(crate) fn extra_bindings(e: &ResolvedEffect, scale: f32) -> (u32, u32) {
    match e.kind.as_str() {
        "razor.color.curves" | "razor.color.creative" => (1, 0),
        "razor.color.hue_curves" => (1, 1),
        "razor.color.lut" => (2, 0),
        "razor.color.qualifier" if reads_neighbors(e, scale) => (1, 0),
        _ => (0, 0),
    }
}

impl Kit {
    /// Draws one stage from `input` into `output` (what the stand-alone pass does).
    pub fn run_stage(&self, encoder: &mut wgpu::CommandEncoder, stage: &Stage, input: &Frame, output: &Frame) {
        match stage {
            Stage::Copy => {
                let size = wgpu::Extent3d { width: input.width.min(output.width), height: input.height.min(output.height), depth_or_array_layers: 1 };
                encoder.copy_texture_to_texture(input.texture.as_image_copy(), output.texture.as_image_copy(), size);
            }
            Stage::Draw { shader, u, binds, .. } => {
                let extras: Vec<Bind> = binds.iter().map(Owned::bind).collect();
                self.s.draw(encoder, *shader, &input.view, &extras, u, &output.view);
            }
            Stage::Qualifier { key, blur, apply } => {
                let matte = self.key_matte(encoder, input, key, *blur);
                self.s.draw(encoder, Shader::QualApply, &input.view, &[Bind::View(&matte)], apply, &output.view);
            }
        }
    }
}

/// The stand-alone pass for one color id.
struct ColorPass {
    kit: Arc<Kit>,
    kinds: &'static [&'static str],
}

impl VideoPass for ColorPass {
    fn kinds(&self) -> &'static [&'static str] {
        self.kinds
    }
    fn apply(&self, ctx: &mut PassCtx, e: &ResolvedEffect, input: &Frame, output: &Frame) -> anyhow::Result<()> {
        let geom = Geom { width: input.width, height: input.height, scale: ctx.scale };
        let stage = self.kit.prepare(e, geom)?;
        self.kit.run_stage(ctx.encoder, &stage, input, output);
        Ok(())
    }
}

fn hash_curve(h: &mut impl std::hash::Hasher, c: &Curve) {
    c.periodic.hash(h);
    c.points.len().hash(h);
    for p in &c.points {
        p[0].to_bits().hash(h);
        p[1].to_bits().hash(h);
    }
}

// ---- razor.color.basic ---------------------------------------------------------------------

impl Kit {
    fn basic(&self, e: &ResolvedEffect) -> Stage {
        let g = |n| num(e, n);
        let (exposure, contrast, sat, vib) = (g("exposure"), g("contrast"), g("saturation"), g("vibrance"));
        let (hi, sh, wh, bl) = (g("highlights"), g("shadows"), g("whites"), g("blacks"));
        let (temp, tint) = (g("temperature"), g("tint"));
        if [exposure, contrast, vib, hi, sh, wh, bl, temp, tint].iter().all(|v| *v == 0.0) && sat == 100.0 {
            return Stage::Copy;
        }
        let wb = white_balance(temp as f64, tint as f64);
        let u = U::new()
            .m3(&wb)
            .v4(exposure.exp2(), (contrast / 100.0 * 0.75).exp2(), sat / 100.0, vib / 100.0)
            .v4(hi / 100.0 * 0.07, sh / 100.0 * 0.07, wh / 100.0 * 0.08, bl / 100.0 * 0.08);
        Stage::draw(Shader::Basic, u, vec![])
    }
}

// ---- razor.color.wheels --------------------------------------------------------------------

impl Kit {
    fn wheels(&self, e: &ResolvedEffect) -> Stage {
        let w = |n| wheel_rgb(vec2(e, n));
        let (lift, gamma, gain, offset) = (w("lift"), w("gamma"), w("gain"), w("offset"));
        let (ll, gl, nl, ol) = (num(e, "lift_luma"), num(e, "gamma_luma"), num(e, "gain_luma"), num(e, "offset_luma"));
        let sat = num(e, "saturation") / 100.0;
        let still = |v: [f32; 3]| v == [0.0; 3];
        if still(lift) && still(gamma) && still(gain) && still(offset) && [ll, gl, nl, ol].iter().all(|v| *v == 0.0) && sat == 1.0 {
            return Stage::Copy;
        }
        let u = U::new()
            .v3(offset.map(|c| ol * STOP + c * STOP), 0.0)
            .v3(lift.map(|c| ll * 0.5 + c * 0.25), 0.0)
            .v3(gain.map(|c| (nl + c * 0.5).exp2()), 0.0)
            .v3(gamma.map(|c| (-(gl + c * 0.5)).exp2()), 0.0)
            .v4(sat, 0.0, 0.0, 0.0);
        Stage::draw(Shader::Wheels, u, vec![])
    }
}

// ---- razor.color.curves --------------------------------------------------------------------

const CURVE_LUT: usize = 1024;

/// Master then per channel, as one LUT per channel (RGBA16F, CURVE_LUT wide).
pub(crate) fn bake_rgb_curves(m: &Curve, r: &Curve, g: &Curve, b: &Curve) -> Vec<u16> {
    let mut v = Vec::with_capacity(CURVE_LUT * 4);
    for i in 0..CURVE_LUT {
        let x = i as f64 / (CURVE_LUT - 1) as f64;
        let mx = eval_curve(m, x);
        v.extend([eval_curve(r, mx), eval_curve(g, mx), eval_curve(b, mx), 1.0].map(|y| f16_bits(y as f32)));
    }
    v
}

impl Kit {
    fn curves(&self, e: &ResolvedEffect) -> Stage {
        let cs = [curve(e, "master"), curve(e, "red"), curve(e, "green"), curve(e, "blue")];
        if cs.iter().all(|c| is_identity(c)) {
            return Stage::Copy;
        }
        let key = hash_of(|h| cs.iter().for_each(|c| hash_curve(h, c)));
        let view = self.curves.lock().unwrap().get_2d(&self.s.gpu, key, [CURVE_LUT as u32, 1], || bake_rgb_curves(cs[0], cs[1], cs[2], cs[3]));
        let u = U::new().v4(CURVE_LUT as f32, 0.0, 0.0, 0.0);
        Stage::draw(Shader::Curves, u, vec![Owned::View(view)])
    }
}

// ---- razor.color.hue_curves ----------------------------------------------------------------

const HUE_LUT: usize = 256;

/// Row 0: hue_sat, hue_hue, hue_luma at hue i / N (periodic). Row 1: luma_sat, sat_sat at
/// i / (N - 1).
pub(crate) fn bake_hue_curves(cs: [&Curve; 5]) -> Vec<u16> {
    let periodic = |c: &Curve| Curve { points: c.points.clone(), periodic: true };
    let (hs, hh, hl) = (periodic(cs[0]), periodic(cs[1]), periodic(cs[2]));
    let mut v = Vec::with_capacity(HUE_LUT * 8);
    for i in 0..HUE_LUT {
        let x = i as f64 / HUE_LUT as f64;
        v.extend([eval_curve(&hs, x), eval_curve(&hh, x), eval_curve(&hl, x), 1.0].map(|y| f16_bits(y as f32)));
    }
    for i in 0..HUE_LUT {
        let x = i as f64 / (HUE_LUT - 1) as f64;
        v.extend([eval_curve(cs[3], x), eval_curve(cs[4], x), 0.5, 1.0].map(|y| f16_bits(y as f32)));
    }
    v
}

impl Kit {
    fn hue_curves(&self, e: &ResolvedEffect) -> Stage {
        let cs = [curve(e, "hue_sat"), curve(e, "hue_hue"), curve(e, "hue_luma"), curve(e, "luma_sat"), curve(e, "sat_sat")];
        if cs.iter().all(|c| is_flat(c, 0.5)) {
            return Stage::Copy;
        }
        let key = hash_of(|h| cs.iter().for_each(|c| hash_curve(h, c)));
        let view = self.hue.lock().unwrap().get_2d(&self.s.gpu, key, [HUE_LUT as u32, 2], || bake_hue_curves(cs));
        let u = U::new().v4(HUE_LUT as f32, 0.0, 0.0, 0.0);
        Stage::draw(Shader::HueCurves, u, vec![Owned::View(view), Owned::Sampler(self.s.linear_repeat.clone())])
    }
}

// ---- razor.color.lut -----------------------------------------------------------------------

/// A parsed LUT uploaded to the GPU.
struct GpuLut {
    n3: u32,
    n1: u32,
    view3: Option<wgpu::TextureView>,
    view1: Option<wgpu::TextureView>,
    min3: [f32; 3],
    max3: [f32; 3],
    min1: [f32; 3],
    max1: [f32; 3],
}

const MAX_1D: usize = 8192;

impl GpuLut {
    fn upload(gpu: &razor_gpu::Gpu, lut: &CubeLut) -> GpuLut {
        let mut g = GpuLut { n3: 0, n1: 0, view3: None, view1: None, min3: lut.min_3d, max3: lut.max_3d, min1: lut.min_1d, max1: lut.max_1d };
        if lut.size_3d > 0 {
            let n = lut.size_3d as u32;
            let data: Vec<u16> = lut.data_3d.iter().flat_map(|c| [c[0], c[1], c[2], 1.0].map(f16_bits)).collect();
            g.view3 = Some(make_texture(gpu, wgpu::TextureDimension::D3, [n, n, n], &data, "razor-color cube 3d").1);
            g.n3 = n;
        }
        if lut.size_1d > 0 {
            // Wider than a texture row allows: resample (rare; 1D LUTs are usually 1024 to 4096).
            let n = lut.size_1d.min(MAX_1D);
            let src = &lut.data_1d;
            let data: Vec<u16> = (0..n)
                .flat_map(|i| {
                    let t = i as f32 / (n - 1) as f32 * (src.len() - 1) as f32;
                    let j = (t.floor() as usize).min(src.len() - 2);
                    let f = t - j as f32;
                    let c = mix3(src[j], src[j + 1], f);
                    [c[0], c[1], c[2], 1.0].map(f16_bits)
                })
                .collect();
            g.view1 = Some(make_texture(gpu, wgpu::TextureDimension::D2, [n as u32, 1, 1], &data, "razor-color cube 1d").1);
            g.n1 = n as u32;
        }
        g
    }
}

struct LutSlot {
    modified: Option<SystemTime>,
    checked: Instant,
    lut: Result<Arc<GpuLut>, String>,
}

/// LUTs by path. Files are re-checked at most once a second and reloaded when they change.
#[derive(Default)]
struct LutCache {
    slots: HashMap<String, LutSlot>,
}

impl LutCache {
    fn get(&mut self, gpu: &razor_gpu::Gpu, path: &str) -> Result<Arc<GpuLut>, String> {
        let now = Instant::now();
        if let Some(s) = self.slots.get_mut(path) {
            if now.duration_since(s.checked) < Duration::from_secs(1) {
                return s.lut.clone();
            }
            s.checked = now;
            let m = std::fs::metadata(path).and_then(|m| m.modified()).ok();
            if m == s.modified {
                return s.lut.clone();
            }
        }
        let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        let lut = CubeLut::load(path).map(|l| Arc::new(GpuLut::upload(gpu, &l))).map_err(|e| e.to_string());
        if let Err(msg) = &lut {
            eprintln!("razor-color: LUT {path}: {msg}");
        }
        self.slots.insert(path.to_string(), LutSlot { modified, checked: now, lut: lut.clone() });
        if self.slots.len() > 64 {
            // Drop the stalest entry so a long session browsing LUTs doesn't grow forever.
            if let Some(k) = self.slots.iter().min_by_key(|(_, s)| s.checked).map(|(k, _)| k.clone()) {
                self.slots.remove(&k);
            }
        }
        lut
    }
}

impl Kit {
    fn lut(&self, e: &ResolvedEffect) -> Stage {
        let path = text(e, "file").trim();
        let intensity = num(e, "intensity") / 100.0;
        if path.is_empty() || intensity <= 0.0 {
            return Stage::Copy;
        }
        // A missing or broken LUT shows the clip ungraded rather than dropping the layer; the
        // error is logged once per file change.
        let Ok(lut) = self.luts.lock().unwrap().get(&self.s.gpu, path) else {
            return Stage::Copy;
        };
        let flags = (lut.view1.is_some() as u32) | ((lut.view3.is_some() as u32) << 1);
        let u = U::new()
            .v3(lut.min3, 0.0)
            .v3(lut.max3, 0.0)
            .v3(lut.min1, 0.0)
            .v3(lut.max1, 0.0)
            .v4(lut.n3 as f32, lut.n1 as f32, intensity.min(1.0), flags as f32);
        let v3 = lut.view3.as_ref().unwrap_or(&self.s.dummy_3d).clone();
        let v1 = lut.view1.as_ref().unwrap_or(&self.s.dummy_2d).clone();
        Stage::draw(Shader::Lut, u, vec![Owned::View(v3), Owned::View(v1)])
    }
}

// ---- razor.color.creative ------------------------------------------------------------------

impl Kit {
    fn look_view(&self, i: usize) -> &wgpu::TextureView {
        self.looks[i].get_or_init(|| {
            let n = LOOK_LUT_SIZE;
            let s = (n - 1) as f32;
            let mut data = Vec::with_capacity(n * n * n * 4);
            for b in 0..n {
                for g in 0..n {
                    for r in 0..n {
                        let c = apply_look(i, [r as f32 / s, g as f32 / s, b as f32 / s]);
                        data.extend([c[0], c[1], c[2], 1.0].map(f16_bits));
                    }
                }
            }
            let n = n as u32;
            make_texture(&self.s.gpu, wgpu::TextureDimension::D3, [n, n, n], &data, "razor-color look").1
        })
    }
}

impl Kit {
    fn creative(&self, e: &ResolvedEffect, geom: Geom) -> Stage {
        let look = look_index(text(e, "look"));
        let intensity = (num(e, "intensity") / 100.0).clamp(0.0, 1.0);
        let (faded, sharpen, vib, sat, bal) =
            (num(e, "faded_film") / 100.0, num(e, "sharpen") / 100.0, num(e, "vibrance") / 100.0, num(e, "saturation") / 100.0, num(e, "tint_balance") / 100.0);
        let st = wheel_rgb(vec2(e, "shadow_tint")).map(|c| c * STOP * 1.5);
        let ht = wheel_rgb(vec2(e, "highlight_tint")).map(|c| c * STOP * 1.5);
        let look_on = look.is_some() && intensity > 0.0;
        if !look_on && faded == 0.0 && sharpen == 0.0 && vib == 0.0 && sat == 1.0 && st == [0.0; 3] && ht == [0.0; 3] {
            return Stage::Copy;
        }
        let view = match look {
            Some(i) if look_on => self.look_view(i),
            _ => &self.s.dummy_3d,
        };
        let u = U::new()
            .v4(if look_on { intensity } else { 0.0 }, faded, sharpen, vib)
            .v4(sat, bal, geom.scale.max(0.35), if look_on { LOOK_LUT_SIZE as f32 } else { 0.0 })
            .v3(st, 0.0)
            .v3(ht, 0.0)
            .v4(1.0 / geom.width as f32, 1.0 / geom.height as f32, 0.0, 0.0);
        let mut st = Stage::draw(Shader::Creative, u, vec![Owned::View(view.clone())]);
        if let Stage::Draw { neighbors, .. } = &mut st {
            *neighbors = reads_neighbors(e, geom.scale);
        }
        st
    }
}

// ---- razor.color.qualifier -----------------------------------------------------------------

/// Two single-channel matte textures of one size. Reused across applies: commands run in order,
/// so a later layer's matte never overwrites one an earlier draw still has to read.
struct Mattes {
    w: u32,
    h: u32,
    a: wgpu::TextureView,
    b: wgpu::TextureView,
}

impl Kit {
    pub(crate) fn mattes(&self, w: u32, h: u32) -> (wgpu::TextureView, wgpu::TextureView) {
        let mut list = self.mattes.lock().unwrap();
        if let Some(m) = list.iter().find(|m| m.w == w && m.h == h) {
            return (m.a.clone(), m.b.clone());
        }
        let make = || {
            self.s
                .gpu
                .device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("razor-color matte"),
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: MATTE_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        // A handful of sizes at most (preview, export, a nested sequence); drop the oldest.
        if list.len() >= 4 {
            list.remove(0);
        }
        let m = Mattes { w, h, a: make(), b: make() };
        let out = (m.a.clone(), m.b.clone());
        list.push(m);
        out
    }
}

impl Kit {
    fn qualifier(&self, e: &ResolvedEffect, geom: Geom) -> Stage {
        let g = |n| num(e, n);
        let (exposure, sat, hue_shift, temp, tint) = (g("exposure"), g("saturation"), g("hue_shift"), g("temperature"), g("tint"));
        let show = flag(e, "show_matte");
        if !show && exposure == 0.0 && sat == 100.0 && hue_shift == 0.0 && temp == 0.0 && tint == 0.0 {
            return Stage::Copy;
        }
        let on = |n| if flag(e, n) { 1.0 } else { 0.0 };
        let mu = U::new()
            .v4(g("hue_center").rem_euclid(360.0) / 360.0, g("hue_width") / 720.0, g("hue_soft") / 360.0, on("hue_on"))
            .v4(g("sat_center") / 100.0, g("sat_width") / 200.0, g("sat_soft") / 100.0, on("sat_on"))
            .v4(g("luma_center") / 100.0, g("luma_width") / 200.0, g("luma_soft") / 100.0, on("luma_on"));
        let sigma = qualifier_sigma(e, geom.scale);
        let blur = (sigma >= 0.3).then(|| ((sigma * 3.0).ceil().min(64.0), sigma));
        let wb = white_balance(temp as f64, tint as f64);
        let au = U::new()
            .m3(&wb)
            .v4(exposure.exp2(), sat / 100.0, hue_shift.to_radians(), 0.0)
            .v4(g("clean_black") / 200.0, g("clean_white") / 200.0, on("invert"), if show { 1.0 } else { 0.0 });
        Stage::Qualifier { key: mu.data, blur, apply: au.data }
    }
}

// ---- razor.color.vignette, bw, tint ----------------------------------------------------------

impl Kit {
    fn vignette(&self, e: &ResolvedEffect, geom: Geom) -> Stage {
        let amount = (num(e, "amount") / 100.0).clamp(-1.0, 1.0);
        if amount == 0.0 {
            return Stage::Copy;
        }
        let u = U::new()
            .v4(amount, num(e, "midpoint") / 100.0, (num(e, "roundness") / 100.0).clamp(-1.0, 1.0), num(e, "feather") / 100.0)
            .v4(geom.width as f32, geom.height as f32, 0.0, 0.0);
        Stage::draw(Shader::Vignette, u, vec![])
    }

    fn bw(&self, e: &ResolvedEffect) -> Stage {
        let amount = (num(e, "amount") / 100.0).clamp(0.0, 1.0);
        if amount == 0.0 {
            return Stage::Copy;
        }
        let u = U::new().v4(num(e, "red") / 100.0, num(e, "green") / 100.0, num(e, "blue") / 100.0, 0.0).v4(amount, 0.0, 0.0, 0.0);
        Stage::draw(Shader::Bw, u, vec![])
    }

    fn tint(&self, e: &ResolvedEffect) -> Stage {
        let amount = (num(e, "amount") / 100.0).clamp(0.0, 1.0);
        if amount == 0.0 {
            return Stage::Copy;
        }
        let lin = |c: Rgba| srgb_to_linear3([c.r, c.g, c.b]);
        let u = U::new().v3(lin(color(e, "map_black")), 0.0).v3(lin(color(e, "map_white")), 0.0).v4(amount, 0.0, 0.0, 0.0);
        Stage::draw(Shader::Tint, u, vec![])
    }
}

// ---- razor.color.match, auto -------------------------------------------------------------

/// Per-channel scale and bias in Oklab for the match transfer.
pub(crate) fn match_transfer(e: &ResolvedEffect) -> ([f32; 3], [f32; 3]) {
    let g = |n| num(e, n);
    let src_m = [g("src_l"), g("src_a"), g("src_b")];
    let src_s = [g("src_l_std"), g("src_a_std"), g("src_b_std")];
    let ref_m = [g("ref_l"), g("ref_a"), g("ref_b")];
    let ref_s = [g("ref_l_std"), g("ref_a_std"), g("ref_b_std")];
    let mut scale = [0, 1, 2].map(|k| (ref_s[k].max(1e-4) / src_s[k].max(1e-4)).clamp(0.25, 4.0));
    let mut bias = [0, 1, 2].map(|k| ref_m[k] - src_m[k] * scale[k]);
    if !flag(e, "match_luma") {
        scale[0] = 1.0;
        bias[0] = 0.0;
    }
    (scale, bias)
}

impl Kit {
    fn match_color(&self, e: &ResolvedEffect) -> Stage {
        let amount = (num(e, "amount") / 100.0).clamp(0.0, 1.0);
        let (scale, bias) = match_transfer(e);
        let noop = scale.iter().all(|s| (s - 1.0).abs() < 1e-6) && bias.iter().all(|b| b.abs() < 1e-6);
        if amount == 0.0 || noop {
            return Stage::Copy;
        }
        let u = U::new().v3(scale, 0.0).v3(bias, 0.0).v4(amount, 0.0, 0.0, 0.0);
        Stage::draw(Shader::Match, u, vec![])
    }

    fn auto(&self, e: &ResolvedEffect) -> Stage {
        let g = |n| num(e, n);
        let gains = [g("gain_r"), g("gain_g"), g("gain_b")];
        let (black, white, gamma, amount) = (g("black"), g("white"), g("gamma").max(0.05), (g("amount") / 100.0).clamp(0.0, 1.0));
        if amount == 0.0 || (gains == [1.0; 3] && black == 0.0 && white == 1.0 && gamma == 1.0) {
            return Stage::Copy;
        }
        let u = U::new().v3(gains, 0.0).v4(black, 1.0 / (white - black).max(0.01), 1.0 / gamma, amount);
        Stage::draw(Shader::Auto, u, vec![])
    }
}

/// Every color effect id this crate implements.
pub const KINDS: &[&str] = &[
    "razor.color.basic",
    "razor.color.wheels",
    "razor.color.curves",
    "razor.color.hue_curves",
    "razor.color.lut",
    "razor.color.creative",
    "razor.color.qualifier",
    "razor.color.vignette",
    "razor.color.bw",
    "razor.color.tint",
    "razor.color.match",
    "razor.color.auto",
];

/// Every pass shares one `Kit` (pipelines, baked curves, LUT and look textures, mattes).
pub(crate) fn build(kit: &Arc<Kit>) -> Vec<Box<dyn VideoPass>> {
    (0..KINDS.len()).map(|i| Box::new(ColorPass { kit: kit.clone(), kinds: &KINDS[i..i + 1] }) as Box<dyn VideoPass>).collect()
}
