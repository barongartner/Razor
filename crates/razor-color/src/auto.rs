//! Auto Color and Match Color: solve a clip's Basic Correction from frames sampled across the
//! clip, on the CPU, so the result is ordinary slider values the inspector shows and the user
//! can edit (one undo step; `razor_core::Project::set_effect_values` writes them).
//!
//! - `auto_color` measures the clip and sets white balance (temperature, tint), exposure,
//!   contrast, whites, blacks and saturation: neutrals neutral, blacks near 0, the top of the
//!   picture near 100 IRE without pushing faces or more of the frame into clipping.
//! - `match_color` fits the same sliders (plus highlights and shadows) so the clip's luma
//!   distribution (a quantile match) and its color balance (mean Oklab a and b, chroma) land on
//!   a reference look. When the sliders can't get close enough it also returns a
//!   `razor.color.match` residual (mean and spread transfer in Oklab) to stack right after Basic
//!   Correction.
//!
//! Both work on `Pool`s: display RGB pixels (Rec.709, sRGB-encoded, what the grade sees) from a
//! few downscaled frames. `BasicModel` is the CPU twin of `shaders/basic.wgsl`; the solvers run
//! their candidates through it, and `tests/reference.rs` holds it to the GPU pass.
//!
//! Lighting (hockey under arena LEDs and sodium lamps, night exteriors):
//! - The white point comes from the pixels that turn neutral under it (iterated gray pixels,
//!   weighted toward bright ones: ice, boards, jerseys' white), not from the frame average, so a
//!   red bench or a green wall doesn't tint the result.
//! - Mixed light: the same estimate per frame region and per frame. When they disagree the
//!   correction is scaled back toward the middle instead of fixing one source and breaking the
//!   other, and the result says so.
//! - Sodium and other near-monochrome light can't be neutralized by a white balance (the
//!   temperature slider reaches about 3900 K); the correction stops at the slider's end and
//!   saturation is not boosted, leaving a warm but natural picture.
//! - Low key (night, a dark arena with bright lights): the midtones move only a little, so a
//!   night stays a night.

use crate::math::*;
use crate::stats::{ColorStats, match_params};
use razor_core::{EffectInstance, Item, ItemKind, MediaId, Time, Value};

/// Downscaled RGBA8 frame (straight alpha, display values), as a frame source hands it over.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rgba8 {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Display RGB pixels from a few frames, with the 3x3 region and frame each came from.
#[derive(Clone, Debug, Default)]
pub struct Pool {
    pub px: Vec<[f32; 3]>,
    /// frame * 9 + region (3x3 grid).
    pub cell: Vec<u16>,
    pub frames: usize,
}

/// Most pixels a pool keeps (spread evenly over its frames).
pub const POOL_PIXELS: usize = 24_000;

impl Pool {
    /// Pool of `frames`, at most `POOL_PIXELS` pixels; transparent pixels are left out.
    pub fn from_frames(frames: &[Rgba8]) -> Pool {
        let mut p = Pool { frames: frames.len(), ..Default::default() };
        let per = POOL_PIXELS / frames.len().max(1);
        for (fi, f) in frames.iter().enumerate() {
            let (w, h) = (f.width as usize, f.height as usize);
            if w == 0 || h == 0 || f.data.len() < w * h * 4 {
                continue;
            }
            let step = (((w * h) as f64 / per.max(1) as f64).sqrt().floor() as usize).max(1);
            for y in (step / 2..h).step_by(step) {
                for x in (step / 2..w).step_by(step) {
                    let o = (y * w + x) * 4;
                    if f.data[o + 3] < 128 {
                        continue;
                    }
                    p.px.push([0, 1, 2].map(|k| f.data[o + k] as f32 / 255.0));
                    p.cell.push((fi * 9 + (y * 3 / h) * 3 + x * 3 / w) as u16);
                }
            }
        }
        p
    }

    /// Pool of float display pixels (tests); one frame, one region.
    pub fn from_pixels(px: Vec<[f32; 3]>) -> Pool {
        let n = px.len();
        Pool { px, cell: vec![0; n], frames: 1 }
    }

    pub fn is_empty(&self) -> bool {
        self.px.is_empty()
    }

    /// The pool after `grade` (display in, display out, clipped to 0..1 like the output).
    pub fn graded(&self, grade: impl Fn([f32; 3]) -> [f32; 3]) -> Pool {
        Pool { px: self.px.iter().map(|&c| grade(c).map(|v| v.clamp(0.0, 1.0))).collect(), cell: self.cell.clone(), frames: self.frames }
    }

    pub fn stats(&self) -> ColorStats {
        let px: Vec<[f32; 4]> = self.px.iter().map(|c| [c[0], c[1], c[2], 1.0]).collect();
        ColorStats::from_pixels(&px)
    }
}

// ---- Basic Correction on the CPU ------------------------------------------------------------

/// The ten Basic Correction sliders, in their UI units.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct BasicParams {
    pub exposure: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    pub temperature: f32,
    pub tint: f32,
    pub saturation: f32,
    pub vibrance: f32,
}

impl Default for BasicParams {
    fn default() -> Self {
        BasicParams { exposure: 0.0, contrast: 0.0, highlights: 0.0, shadows: 0.0, whites: 0.0, blacks: 0.0, temperature: 0.0, tint: 0.0, saturation: 100.0, vibrance: 0.0 }
    }
}

pub const BASIC: &str = "razor.color.basic";
pub const MATCH: &str = "razor.color.match";

impl BasicParams {
    pub fn values(&self) -> Vec<(&'static str, Value)> {
        let f = |v: f32| Value::Float(v as f64);
        vec![
            ("exposure", f(self.exposure)),
            ("contrast", f(self.contrast)),
            ("highlights", f(self.highlights)),
            ("shadows", f(self.shadows)),
            ("whites", f(self.whites)),
            ("blacks", f(self.blacks)),
            ("temperature", f(self.temperature)),
            ("tint", f(self.tint)),
            ("saturation", f(self.saturation)),
            ("vibrance", f(self.vibrance)),
        ]
    }

    /// Static values of a Basic Correction effect (defaults for missing params; keyframed
    /// params read at their first key).
    pub fn of_effect(e: &EffectInstance) -> BasicParams {
        let d = BasicParams::default();
        let g = |n: &str, def: f32| e.params.get(n).map(|p| p.keys.first().map(|k| &k.v).unwrap_or(&p.value)).and_then(Value::as_f64).filter(|v| v.is_finite()).map(|v| v as f32).unwrap_or(def);
        BasicParams {
            exposure: g("exposure", d.exposure),
            contrast: g("contrast", d.contrast),
            highlights: g("highlights", d.highlights),
            shadows: g("shadows", d.shadows),
            whites: g("whites", d.whites),
            blacks: g("blacks", d.blacks),
            temperature: g("temperature", d.temperature),
            tint: g("tint", d.tint),
            saturation: g("saturation", d.saturation),
            vibrance: g("vibrance", d.vibrance),
        }
    }

    /// Rounded to the sliders' steps (whole numbers, exposure to 0.01 stop) and clamped to
    /// their ranges.
    pub fn rounded(&self) -> BasicParams {
        let r = |v: f32, lo: f32, hi: f32| v.round().clamp(lo, hi) + 0.0;
        BasicParams {
            exposure: ((self.exposure * 100.0).round() / 100.0).clamp(-5.0, 5.0) + 0.0,
            contrast: r(self.contrast, -100.0, 100.0),
            highlights: r(self.highlights, -100.0, 100.0),
            shadows: r(self.shadows, -100.0, 100.0),
            whites: r(self.whites, -100.0, 100.0),
            blacks: r(self.blacks, -100.0, 100.0),
            temperature: r(self.temperature, -100.0, 100.0),
            tint: r(self.tint, -100.0, 100.0),
            saturation: r(self.saturation, 0.0, 200.0),
            vibrance: r(self.vibrance, -100.0, 100.0),
        }
    }
}

/// Basic Correction with its uniforms worked out, applied per pixel exactly like
/// `shaders/basic.wgsl`.
#[derive(Clone, Debug)]
pub struct BasicModel {
    wb: [[f32; 3]; 3],
    gain: f32,
    contrast: f32,
    sat: f32,
    vib: f32,
    zones: [f32; 4],
    identity: bool,
}

impl BasicModel {
    pub fn new(p: &BasicParams) -> BasicModel {
        let identity = [p.exposure, p.contrast, p.vibrance, p.highlights, p.shadows, p.whites, p.blacks, p.temperature, p.tint].iter().all(|v| *v == 0.0) && p.saturation == 100.0;
        BasicModel {
            wb: white_balance(p.temperature as f64, p.tint as f64),
            gain: p.exposure.exp2(),
            contrast: (p.contrast / 100.0 * 0.75).exp2(),
            sat: p.saturation / 100.0,
            vib: p.vibrance / 100.0,
            zones: [p.highlights / 100.0 * 0.07, p.shadows / 100.0 * 0.07, p.whites / 100.0 * 0.08, p.blacks / 100.0 * 0.08],
            identity,
        }
    }

    /// Display in, display out (not clipped).
    pub fn apply(&self, c: [f32; 3]) -> [f32; 3] {
        if self.identity {
            return c;
        }
        let l = srgb_to_linear3(c);
        let l = apply_m3(&self.wb, l).map(|v| v * self.gain);
        let mut y = l.map(|v| (lin_to_log(v) - PIVOT) * self.contrast + PIVOT);
        let t = ((dot3(y, LUMA709) - 0.072_905_5) / 0.481_888_5).clamp(0.0, 1.0);
        let w_h = smoothstep(0.35, 0.8, t);
        let w_s = 1.0 - smoothstep(0.2, 0.65, t);
        let w_w = smoothstep(0.65, 1.0, t);
        let w_b = 1.0 - smoothstep(0.0, 0.35, t);
        let z = self.zones;
        let shift = z[0] * w_h + z[1] * w_s + z[2] * w_w + z[3] * w_b;
        y = y.map(|v| v + shift);
        let d = linear_to_srgb3(y.map(log_to_lin));
        saturate_disp(vibrance_disp(d, self.vib), self.sat)
    }
}

fn saturate_disp(d: [f32; 3], k: f32) -> [f32; 3] {
    if k == 1.0 {
        return d;
    }
    let y = luma(d);
    d.map(|v| y + (v - y) * k)
}

fn vibrance_disp(d: [f32; 3], v: f32) -> [f32; 3] {
    if v == 0.0 {
        return d;
    }
    let mx = d[0].max(d[1]).max(d[2]);
    let mn = d[0].min(d[1]).min(d[2]);
    let s = ((mx - mn) / mx.max(1e-6)).clamp(0.0, 1.0);
    let h = hue(d);
    let skin = smoothstep(0.0, 0.03, h) * (1.0 - smoothstep(0.09, 0.14, h));
    let protect = if v > 0.0 { 1.0 - 0.7 * skin } else { 1.0 };
    let k = 1.0 + v * (1.0 - s) * (1.0 - s) * protect;
    saturate_disp(d, k.max(0.0))
}

/// CPU twin of `razor.color.match` (amount 0..100).
pub fn match_model(params: &[(&str, Value)], amount: f32) -> impl Fn([f32; 3]) -> [f32; 3] + use<> {
    let g = |n: &str, d: f32| params.iter().find(|(k, _)| *k == n).and_then(|(_, v)| v.as_f64()).map(|v| v as f32).unwrap_or(d);
    let (sm, ss) = ([g("src_l", 0.5), g("src_a", 0.0), g("src_b", 0.0)], [g("src_l_std", 0.2), g("src_a_std", 0.05), g("src_b_std", 0.05)]);
    let (rm, rs) = ([g("ref_l", 0.5), g("ref_a", 0.0), g("ref_b", 0.0)], [g("ref_l_std", 0.2), g("ref_a_std", 0.05), g("ref_b_std", 0.05)]);
    let scale = [0, 1, 2].map(|k| (rs[k].max(1e-4) / ss[k].max(1e-4)).clamp(0.25, 4.0));
    let bias = [0, 1, 2].map(|k| rm[k] - sm[k] * scale[k]);
    let a = (amount / 100.0).clamp(0.0, 1.0);
    move |c: [f32; 3]| {
        let lab = oklab(srgb_to_linear3(c));
        let m = [0, 1, 2].map(|k| lab[k] * scale[k] + bias[k]);
        linear_to_srgb3(oklab_inv([0, 1, 2].map(|k| lab[k] + (m[k] - lab[k]) * a)))
    }
}

// ---- Measuring a look -----------------------------------------------------------------------

/// What a pool looks like, in the numbers the solvers aim at (and the tests check).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Look {
    /// Display luma (Rec.709 weights on display values) at 0.5%, 50% and 99.5%.
    pub black: f32,
    pub median: f32,
    pub white: f32,
    /// Share of pixels with a channel at 0.995 or above.
    pub clipped: f32,
    /// Oklab chroma of the measured white point (0 = neutral). See `Look::neutral_ab`.
    pub neutral_chroma: f32,
    /// Oklab a, b of the measured white point.
    pub neutral_ab: [f32; 2],
    /// Mean and spread of Oklab L, a, b.
    pub lab_mean: [f32; 3],
    pub lab_std: [f32; 3],
    /// 95th percentile of Oklab chroma (how colorful the colorful parts are; a rink is
    /// mostly white ice, so a lower percentile would only measure the ice).
    pub chroma_p95: f32,
    /// 95th percentile display luma of skin-like pixels, when there are enough of them.
    pub skin_p95: Option<f32>,
}

fn quantiles(v: &mut [f32], qs: &[f32]) -> Vec<f32> {
    if v.is_empty() {
        return vec![0.0; qs.len()];
    }
    let n = v.len();
    qs.iter()
        .map(|&q| {
            let pos = q.clamp(0.0, 1.0) * (n - 1) as f32;
            let i = pos.floor() as usize;
            let f = pos - i as f32;
            let a = *v.select_nth_unstable_by(i, |a, b| a.total_cmp(b)).1;
            if f > 0.0 && i + 1 < n {
                let b = *v.select_nth_unstable_by(i + 1, |a, b| a.total_cmp(b)).1;
                a + (b - a) * f
            } else {
                a
            }
        })
        .collect()
}

fn lab_of(c: [f32; 3]) -> [f32; 3] {
    oklab(srgb_to_linear3(c))
}

/// Skin-like: Oklab hue between red-orange and yellow-orange, moderate chroma and lightness.
fn is_skin(lab: [f32; 3]) -> bool {
    let c = lab[1].hypot(lab[2]);
    let h = lab[2].atan2(lab[1]).to_degrees();
    (0.03..0.16).contains(&c) && (25.0..80.0).contains(&h) && (0.35..0.92).contains(&lab[0])
}

impl Look {
    pub fn of(pool: &Pool) -> Look {
        let mut l: Vec<f32> = pool.px.iter().map(|&c| luma(c)).collect();
        let q = quantiles(&mut l, &[0.005, 0.5, 0.995]);
        let clipped = pool.px.iter().filter(|c| c.iter().any(|&v| v >= 0.995)).count() as f32 / pool.px.len().max(1) as f32;
        let labs: Vec<[f32; 3]> = pool.px.iter().map(|&c| lab_of(c)).collect();
        let s = pool.stats();
        let mut chroma: Vec<f32> = labs.iter().map(|l| l[1].hypot(l[2])).collect();
        let chroma_p95 = quantiles(&mut chroma, &[0.95])[0];
        let mut skin: Vec<f32> = pool.px.iter().zip(&labs).filter(|(_, l)| is_skin(**l)).map(|(c, _)| luma(*c)).collect();
        let skin_p95 = (skin.len() >= (pool.px.len() / 300).max(20)).then(|| quantiles(&mut skin, &[0.95])[0]);
        let wp = white_point(pool).map(|w| w.est).unwrap_or([1.0; 3]);
        let wl = oklab(wp.map(|v| v / luma(wp).max(1e-6) * 0.2));
        Look {
            black: q[0],
            median: q[1],
            white: q[2],
            clipped,
            neutral_chroma: wl[1].hypot(wl[2]),
            neutral_ab: [wl[1], wl[2]],
            lab_mean: s.lab_mean,
            lab_std: s.lab_std,
            chroma_p95,
            skin_p95,
        }
    }
}

// ---- White point ----------------------------------------------------------------------------

/// The light's color as measured from a pool.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct WhitePoint {
    /// Linear RGB of a neutral under this light (any scale).
    pub est: [f32; 3],
    /// Share of the usable pixels that turned out neutral under it (0..1).
    pub support: f32,
    /// Spread of the per-region and per-frame estimates in Oklab a/b (0 = one light).
    pub spread: f32,
}

/// Oklab a, b of a linear color normalised to luma 0.2.
fn chroma_ab(est: [f32; 3]) -> [f32; 2] {
    let y = luma(est).max(1e-6);
    let l = oklab(est.map(|v| v / y * 0.2));
    [l[1], l[2]]
}

/// The light whose white balance correction is `m` (what `m` turns neutral).
fn light_of(m: &[[f32; 3]; 3]) -> [f32; 3] {
    // Solve m * x = [1, 1, 1].
    let a: Vec<Vec<f64>> = m.iter().map(|r| r.iter().map(|v| *v as f64).collect()).collect();
    solve(a, vec![1.0; 3]).map(|x| [x[0] as f32, x[1] as f32, x[2] as f32]).unwrap_or([1.0; 3])
}

/// Is `c` (linear) near neutral once `g` (per channel gains) is applied? The allowance grows a
/// little with lightness, like the eye's.
fn near_neutral(c: &[f32; 3], g: [f32; 3], thr: f32) -> bool {
    let l = oklab([c[0] * g[0], c[1] * g[1], c[2] * g[2]]);
    l[1].hypot(l[2]) < thr * (0.6 + 0.6 * l[0])
}

fn gains_for(est: [f32; 3]) -> [f32; 3] {
    let y = luma(est).max(1e-6);
    est.map(|v| y / v.max(1e-6))
}

/// The plausible light that makes the most of the picture neutral: every white balance the
/// sliders can set (a grid over temperature and tint) is tried, and each pixel that turns
/// neutral votes with its brightness (bright neutrals, like ice and boards, are the most
/// reliable; a red jersey is dark in luma, so it can't outvote the ice). A mild preference for
/// small corrections breaks near ties.
fn likeliest_light(px: &[[f32; 3]], step: usize) -> Option<[f32; 3]> {
    if px.is_empty() {
        return None;
    }
    let mut best: Option<(f32, [f32; 3])> = None;
    for ti in (-100..=100).step_by(step) {
        for ni in (-100..=100).step_by(step) {
            let est = light_of(&white_balance(ti as f64, ni as f64));
            let g = gains_for(est);
            let support: f32 = px.iter().filter(|c| near_neutral(c, g, 0.03)).map(|c| luma(*c)).sum();
            let d2 = ((ti * ti + ni * ni) as f32) / 10_000.0;
            let score = support / (1.0 + 0.15 * d2);
            if best.map(|b| score > b.0).unwrap_or(true) {
                best = Some((score, est));
            }
        }
    }
    best.filter(|b| b.0 > 0.0).map(|b| b.1)
}

/// Gray pixels around `start`: keep the pixels near neutral under the estimate, average their
/// chromaticity (weighted by brightness), tighten, repeat. Returns the estimate and how many
/// pixels backed it.
fn gray_pixels(px: &[[f32; 3]], start: [f32; 3]) -> ([f32; 3], usize) {
    let mut est = start;
    let mut n = 0;
    for thr in [0.05f32, 0.04, 0.035, 0.03, 0.03] {
        let g = gains_for(est);
        let mut s = [0.0f64; 3];
        let mut wsum = 0.0f64;
        let mut k = 0;
        for c in px.iter().filter(|c| near_neutral(c, g, thr)) {
            let y = luma(*c).max(1e-6);
            let w = y as f64;
            for j in 0..3 {
                s[j] += (c[j] / y) as f64 * w;
            }
            wsum += w;
            k += 1;
        }
        if k < 8 || wsum <= 0.0 {
            break;
        }
        est = [0, 1, 2].map(|j| (s[j] / wsum) as f32);
        n = k;
    }
    (est, n)
}

/// The light of a set of linear pixels: likeliest plausible light, refined on its gray pixels.
fn light_estimate(px: &[[f32; 3]], step: usize) -> Option<([f32; 3], usize)> {
    let start = likeliest_light(px, step)?;
    Some(gray_pixels(px, start))
}

/// Pixels a white point can be read from: not clipped (a clipped channel lies about the light),
/// not near black (noise), linear. At most ~6000, spread evenly.
fn usable(pool: &Pool) -> (Vec<[f32; 3]>, Vec<u16>) {
    let n = pool.px.iter().filter(|c| !(c.iter().any(|&v| v >= 0.97) || luma(**c) < 0.12)).count();
    let stride = n.div_ceil(6000).max(1);
    let mut px = Vec::new();
    let mut cells = Vec::new();
    let mut i = 0usize;
    for (c, cell) in pool.px.iter().zip(&pool.cell) {
        if c.iter().any(|&v| v >= 0.97) || luma(*c) < 0.12 {
            continue;
        }
        i += 1;
        if i % stride != 0 {
            continue;
        }
        px.push(srgb_to_linear3(*c));
        cells.push(*cell);
    }
    (px, cells)
}

/// Linear RGB with these Oklab a, b (any brightness).
fn light_from_ab(ab: [f32; 2]) -> [f32; 3] {
    oklab_inv([0.2f32.cbrt(), ab[0], ab[1]]).map(|v| v.max(1e-4))
}

/// Measure the light. None when the pool has (almost) nothing usable.
///
/// Under one light `est` is that light. Under mixed light (the estimates of the frame's
/// regions, or of different frames, disagree) `est` is the middle of the two most different
/// ones, so the correction doesn't fix one source by pushing the other further off.
pub fn white_point(pool: &Pool) -> Option<WhitePoint> {
    let (px, cells) = usable(pool);
    if px.len() < 32 {
        return None;
    }
    let (global, n) = light_estimate(&px, 10)?;
    // Per region (3x3, all frames together) and per frame.
    let mut sets: Vec<Vec<[f32; 3]>> = vec![Vec::new(); 9 + pool.frames.max(1)];
    for (c, cell) in px.iter().zip(&cells) {
        sets[(*cell % 9) as usize].push(*c);
        if pool.frames > 1 {
            if let Some(fr) = sets.get_mut(9 + (*cell / 9) as usize) {
                fr.push(*c);
            }
        }
    }
    let center = chroma_ab(global);
    let min = (px.len() / 40).max(24);
    let mut found: Vec<([f32; 2], f32)> = Vec::new();
    for set in sets.iter().filter(|s| s.len() >= min) {
        if let Some((e, k)) = light_estimate(set, 25) {
            if k * 20 >= set.len() {
                found.push((chroma_ab(e), (k as f32).sqrt()));
            }
        }
    }
    let wsum: f32 = found.iter().map(|f| f.1).sum();
    let spread = if wsum > 0.0 { (found.iter().map(|(ab, w)| w * ((ab[0] - center[0]).powi(2) + (ab[1] - center[1]).powi(2))).sum::<f32>() / wsum).sqrt() } else { 0.0 };
    let mut est = global;
    if spread > MIXED_SPREAD && found.len() >= 2 {
        let mut far = (0, 1, -1.0f32);
        for i in 0..found.len() {
            for j in i + 1..found.len() {
                let d = (found[i].0[0] - found[j].0[0]).hypot(found[i].0[1] - found[j].0[1]);
                if d > far.2 {
                    far = (i, j, d);
                }
            }
        }
        let (a, b) = (found[far.0].0, found[far.1].0);
        est = light_from_ab([(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]);
    }
    Some(WhitePoint { est, support: n as f32 / px.len() as f32, spread })
}

/// Blown to (nearly) white: a channel clipped and the others high too. Blown faces or jerseys
/// (one channel clipped, the others well below) still carry their color and don't count.
fn blown_white(c: &[f32; 3]) -> bool {
    c.iter().any(|&v| v >= 0.98) && c.iter().all(|&v| v >= 0.8)
}

/// Mean Oklab chroma of blown white pixels after white balance `tt`, and how many there are.
fn clipped_chroma(pool: &Pool, tt: [f32; 2]) -> (f32, usize) {
    let m = white_balance(tt[0] as f64, tt[1] as f64);
    let mut sum = 0.0f32;
    let mut n = 0usize;
    for c in pool.px.iter().filter(|c| blown_white(c)) {
        // At a fixed brightness: exposure comes later and usually pulls blown areas back under
        // white, where the tint shows in full, so a clamp here would hide it.
        let ab = chroma_ab(apply_m3(&m, srgb_to_linear3(*c)));
        sum += ab[0].hypot(ab[1]);
        n += 1;
    }
    (if n > 0 { sum / n as f32 } else { 0.0 }, n)
}

/// The strength (at most `s`) at which white balance `full` leaves the frame's clipped areas no
/// more colored than they were (or than 0.03, whichever is more). Frames with few clipped
/// pixels keep `s`.
fn protect_clipped(pool: &Pool, full: [f32; 2], s: f32) -> f32 {
    let (before, n) = clipped_chroma(pool, [0.0, 0.0]);
    if n * 50 < pool.px.len() {
        return s;
    }
    let allow = before.max(0.03);
    let ok = |k: f32| clipped_chroma(pool, [full[0] * k, full[1] * k]).0 <= allow;
    if ok(s) {
        return s;
    }
    let (mut lo, mut hi) = (0.0f32, s);
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        if ok(mid) { lo = mid } else { hi = mid }
    }
    lo
}

/// Region estimates further apart than this (Oklab a/b, RMS) mean mixed light.
const MIXED_SPREAD: f32 = 0.012;

/// Temperature and tint (slider units, clamped to -100..100) that make `est` neutral, and how
/// far from neutral it still is after them (Oklab chroma at luma 0.2).
pub fn white_balance_for(est: [f32; 3]) -> ([f32; 2], f32) {
    let resid = |t: [f32; 2]| -> [f32; 2] {
        let m = white_balance(t[0] as f64, t[1] as f64);
        chroma_ab(apply_m3(&m, est))
    };
    let mut x = [0.0f32; 2];
    let mut r = resid(x);
    for _ in 0..30 {
        let h = 0.5;
        let rx = resid([x[0] + h, x[1]]);
        let ry = resid([x[0], x[1] + h]);
        let j = [[(rx[0] - r[0]) / h, (ry[0] - r[0]) / h], [(rx[1] - r[1]) / h, (ry[1] - r[1]) / h]];
        // Damped Gauss-Newton on two unknowns.
        let jtj = [
            [j[0][0] * j[0][0] + j[1][0] * j[1][0] + 1e-7, j[0][0] * j[0][1] + j[1][0] * j[1][1]],
            [j[0][0] * j[0][1] + j[1][0] * j[1][1], j[0][1] * j[0][1] + j[1][1] * j[1][1] + 1e-7],
        ];
        let jtr = [j[0][0] * r[0] + j[1][0] * r[1], j[0][1] * r[0] + j[1][1] * r[1]];
        let det = jtj[0][0] * jtj[1][1] - jtj[0][1] * jtj[1][0];
        if det.abs() < 1e-14 {
            break;
        }
        let d = [-(jtj[1][1] * jtr[0] - jtj[0][1] * jtr[1]) / det, -(jtj[0][0] * jtr[1] - jtj[1][0] * jtr[0]) / det];
        let mut step = 1.0f32;
        let cost = r[0] * r[0] + r[1] * r[1];
        let mut moved = false;
        while step > 1e-3 {
            let nx = [(x[0] + d[0] * step).clamp(-100.0, 100.0), (x[1] + d[1] * step).clamp(-100.0, 100.0)];
            let nr = resid(nx);
            if nr[0] * nr[0] + nr[1] * nr[1] < cost {
                x = nx;
                r = nr;
                moved = true;
                break;
            }
            step *= 0.5;
        }
        if !moved || (d[0].abs() + d[1].abs()) * step < 0.01 {
            break;
        }
    }
    (x, r[0].hypot(r[1]))
}

// ---- A small Levenberg-Marquardt ------------------------------------------------------------

/// Minimizes the sum of squares of `f(x)` within `lo..hi`, starting at `x`. `h` are the finite
/// difference steps (big enough to move pixel quantiles).
fn least_squares(f: &dyn Fn(&[f32]) -> Vec<f32>, x: &mut Vec<f32>, lo: &[f32], hi: &[f32], h: &[f32], iters: usize) {
    let n = x.len();
    let cost = |r: &[f32]| r.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>();
    let mut r = f(x);
    let mut c = cost(&r);
    let mut mu = 1e-2f64;
    for _ in 0..iters {
        let m = r.len();
        let mut j = vec![vec![0.0f64; n]; m];
        for k in 0..n {
            let mut xp = x.clone();
            // Step away from a bound.
            let step = if xp[k] + h[k] > hi[k] { -h[k] } else { h[k] };
            xp[k] += step;
            let rp = f(&xp);
            for i in 0..m {
                j[i][k] = ((rp[i] - r[i]) / step) as f64;
            }
        }
        let mut a = vec![vec![0.0f64; n]; n];
        let mut g = vec![0.0f64; n];
        for i in 0..m {
            for p in 0..n {
                g[p] += j[i][p] * r[i] as f64;
                for q in 0..n {
                    a[p][q] += j[i][p] * j[i][q];
                }
            }
        }
        let mut improved = false;
        for _ in 0..8 {
            let mut aa = a.clone();
            for p in 0..n {
                aa[p][p] += mu * (a[p][p] + 1e-6);
            }
            let Some(d) = solve(aa, g.iter().map(|v| -v).collect()) else { break };
            let xn: Vec<f32> = (0..n).map(|k| (x[k] + d[k] as f32).clamp(lo[k], hi[k])).collect();
            let rn = f(&xn);
            let cn = cost(&rn);
            if cn < c {
                let gain = c - cn;
                *x = xn;
                r = rn;
                c = cn;
                mu = (mu / 3.0).max(1e-7);
                improved = gain > 1e-6 * c.max(1e-9);
                break;
            }
            mu *= 4.0;
        }
        if !improved {
            break;
        }
    }
}

/// Gaussian elimination with partial pivoting.
fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for col in 0..n {
        let piv = (col..n).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[piv][col].abs() < 1e-18 {
            return None;
        }
        a.swap(col, piv);
        b.swap(col, piv);
        for row in col + 1..n {
            let k = a[row][col] / a[col][col];
            for c2 in col..n {
                a[row][c2] -= k * a[col][c2];
            }
            b[row] -= k * b[col];
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let s: f64 = (row + 1..n).map(|c2| a[row][c2] * x[c2]).sum();
        x[row] = (b[row] - s) / a[row][row];
    }
    Some(x)
}

// ---- Auto Color -----------------------------------------------------------------------------

/// What Auto Color decided for a clip, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct AutoResult {
    pub params: BasicParams,
    /// The look before and after (`after` uses the rounded params).
    pub before: Look,
    pub after: Look,
    /// How much of the white balance was applied (1 = fully neutral).
    pub wb_strength: f32,
    /// Plain notes for the user and Claude ("mixed light: white balance at 60%").
    pub notes: Vec<String>,
}

/// Solve Basic Correction for a clip from its pooled frames (display values of the media, the
/// picture Basic Correction gets).
pub fn auto_color(pool: &Pool) -> Result<AutoResult, String> {
    if pool.px.len() < 64 {
        return Err("not enough picture to measure (the frames are empty or transparent)".into());
    }
    let before = Look::of(pool);
    let mut notes = Vec::new();

    // 1. White balance.
    let (mut temp, mut tint, mut strength) = (0.0f32, 0.0f32, 0.0f32);
    let mut warm_light = false;
    if let Some(wp) = white_point(pool) {
        let ([t, n], left) = white_balance_for(wp.est);
        // Confidence: how much of the picture backs the estimate.
        let mut s = if wp.support >= 0.04 {
            1.0
        } else if wp.support >= 0.01 {
            0.75
        } else {
            notes.push("few neutral areas: white balance kept gentle".into());
            0.45
        };
        if wp.spread > MIXED_SPREAD {
            let k = (1.0 - (wp.spread - MIXED_SPREAD) / 0.1).clamp(0.8, 1.0);
            s *= k;
            notes.push(format!("mixed light: balanced between the sources at {:.0}% so neither goes off", k * 100.0));
        }
        if left > 0.02 {
            warm_light = chroma_ab(wp.est)[1] > 0.0;
            notes.push(if warm_light { "very warm light (sodium or tungsten): corrected as far as white balance goes, some warmth stays".into() } else { "strong color cast: corrected as far as white balance goes".into() });
        }
        // Clipped highlights (blown ice, lamps) carry no color information, so the correction
        // can't be right for them: it would turn white ice cyan or pink. Back off until those
        // areas are no more colored than they were (bisection on the strength).
        let s2 = protect_clipped(pool, [t, n], s);
        if s2 < s - 0.05 {
            notes.push(format!("blown highlights: white balance at {:.0}% so they stay white", s2 / s * 100.0));
        }
        let s = s2;
        temp = t * s;
        tint = n * s;
        strength = s;
    } else {
        notes.push("nothing neutral to measure: white balance left alone".into());
    }

    // 2. Tones on the white balanced picture. First exposure alone puts the top of the picture
    // near 100 IRE (the scene keeps its own key: ice stays bright, a night stays dark), then
    // contrast, whites and blacks set the black point and nudge the midtones, staying close to
    // that exposure. Faces stay under 0.88 and no more of the frame clips than before.
    let wb = BasicParams { temperature: temp, tint, ..Default::default() };
    let wb_look = Look::of(&pool.graded(|c| BasicModel::new(&wb).apply(c)));
    let low_key = wb_look.median < 0.2 && wb_look.white > 0.6;
    if low_key {
        notes.push("low key (night or dark arena): midtones only nudged".into());
    }
    let lo_t = if wb_look.black > 0.03 { 0.015 } else { wb_look.black.max(0.0) };
    let hi_t = if wb_look.white < 0.95 { 0.95 } else { wb_look.white.min(0.985) };
    let clip_allow = before.clipped.max(wb_look.clipped) + 0.003;
    let check_skin = before.skin_p95.is_some() || wb_look.skin_p95.is_some();
    // (black, median, white, clipped, skin p95 over 0.88)
    let measure = |x: &[f32]| -> [f32; 5] {
        let p = BasicParams { exposure: x[0], contrast: x[1], whites: x[2], blacks: x[3], temperature: temp, tint, ..Default::default() };
        let m = BasicModel::new(&p);
        let mut l = Vec::with_capacity(pool.px.len());
        let mut skin = Vec::new();
        let mut clipped = 0usize;
        for &c in &pool.px {
            let g = m.apply(c).map(|v| v.clamp(0.0, 1.0));
            if g.iter().any(|&v| v >= 0.995) {
                clipped += 1;
            }
            let y = luma(g);
            l.push(y);
            if check_skin && is_skin(lab_of(g)) {
                skin.push(y);
            }
        }
        let q = quantiles(&mut l, &[0.005, 0.5, 0.995]);
        let skin_over = if skin.len() >= 20 { (quantiles(&mut skin, &[0.95])[0] - 0.88).max(0.0) } else { 0.0 };
        [q[0], q[1], q[2], clipped as f32 / pool.px.len() as f32, skin_over]
    };
    let guards = |m: &[f32; 5]| [((m[3] - clip_allow).max(0.0)) / 0.002, m[4] / 0.005];
    let ev_hi = if low_key { 1.5 } else { 2.5 };
    let mut e = vec![0.0f32];
    let stage_a = |x: &[f32]| -> Vec<f32> {
        let m = measure(&[x[0], 0.0, 0.0, 0.0]);
        let mut r = vec![(m[2] - hi_t) / 0.01];
        r.extend(guards(&m));
        r.push(x[0] / 4.0);
        r
    };
    least_squares(&stage_a, &mut e, &[-2.5], &[ev_hi], &[0.04], 30);
    let e0 = e[0];
    let mid_a = measure(&[e0, 0.0, 0.0, 0.0])[1];
    let mid_t = mid_a + (0.42 - mid_a) * if low_key { 0.1 } else { 0.25 };
    let stage_b = |x: &[f32]| -> Vec<f32> {
        let m = measure(x);
        let mut r = vec![(m[0] - lo_t) / 0.02, (m[2] - hi_t) / 0.01, (m[1] - mid_t) / 0.04];
        r.extend(guards(&m));
        // Contrast moves every tone, so it costs the most; blacks only touch the bottom.
        r.extend([(x[0] - e0) / 0.6, x[1] / 25.0, x[2] / 40.0, x[3] / 55.0]);
        r
    };
    let mut x = vec![e0, 0.0, 0.0, 0.0];
    // Blacks never lift (that's the milky look Auto Color removes).
    least_squares(&stage_b, &mut x, &[-2.5, -30.0, -70.0, -90.0], &[ev_hi, 40.0, 70.0, 10.0], &[0.04, 2.0, 2.0, 2.0], 30);

    // 3. Saturation: bring flat pictures up a little, tame loud ones; never boost a picture
    // whose light we couldn't fully neutralize (that would boost the cast).
    let toned = BasicParams { exposure: x[0], contrast: x[1], whites: x[2], blacks: x[3], temperature: temp, tint, ..Default::default() };
    let tl = Look::of(&pool.graded(|c| BasicModel::new(&toned).apply(c)));
    let c = tl.chroma_p95;
    let mut sat = if c < 0.08 && c > 1e-3 {
        (100.0 * (0.08 / c).powf(0.5)).min(115.0)
    } else if c > 0.2 {
        (100.0 * (0.2 / c).powf(0.5)).max(90.0)
    } else {
        100.0
    };
    if (warm_light || strength < 0.7) && sat > 100.0 {
        sat = 100.0;
    }
    // Blown whites once more with the whole grade (contrast works per channel in log, so it
    // deepens whatever tint the white balance left in them): back the white balance off until
    // they look no more colored than before.
    let mut toned = toned;
    let graded_blown = |p: &BasicParams| -> f32 {
        let m = BasicModel::new(p);
        let v: Vec<f32> = pool.px.iter().filter(|c| blown_white(c)).map(|c| {
            let l = lab_of(m.apply(*c).map(|v| v.clamp(0.0, 1.0)));
            l[1].hypot(l[2])
        }).collect();
        if v.is_empty() { 0.0 } else { v.iter().sum::<f32>() / v.len() as f32 }
    };
    let blown_n = pool.px.iter().filter(|c| blown_white(c)).count();
    if blown_n * 50 >= pool.px.len() && graded_blown(&toned) > 0.015 {
        // They were white in the world, so the best strength is the one that leaves them most
        // neutral (a magnitude check alone would let cream flip to an equally strong cyan).
        let at = |k: f32| graded_blown(&BasicParams { temperature: temp * k, tint: tint * k, ..toned });
        let (mut a, mut b) = (0.0f32, 1.0f32);
        for _ in 0..14 {
            let (m1, m2) = (a + (b - a) / 3.0, b - (b - a) / 3.0);
            if at(m1) <= at(m2) { b = m2 } else { a = m1 }
        }
        let k = (a + b) / 2.0;
        if k < 0.95 {
            notes.retain(|n| !n.starts_with("blown"));
            notes.push(format!("blown highlights: white balance at {:.0}% so they stay white", strength * k * 100.0));
            strength *= k;
            toned.temperature = temp * k;
            toned.tint = tint * k;
        }
    }
    let params = BasicParams { saturation: sat, ..toned }.rounded();
    let after = Look::of(&pool.graded(|c| BasicModel::new(&params).apply(c)));
    Ok(AutoResult { params, before, after, wb_strength: strength, notes })
}

// ---- Match Color ----------------------------------------------------------------------------

/// What Match Color decided for a clip.
#[derive(Clone, Debug, PartialEq)]
pub struct MatchResult {
    pub params: BasicParams,
    /// `razor.color.match` params to stack after Basic Correction, when the sliders alone left
    /// a visible difference.
    pub residual: Option<Vec<(&'static str, Value)>>,
    pub before: Look,
    pub after: Look,
    pub reference: Look,
    pub notes: Vec<String>,
}

const MATCH_Q: [f32; 7] = [0.02, 0.1, 0.25, 0.5, 0.75, 0.9, 0.98];
const MATCH_QW: [f32; 7] = [0.7, 1.0, 1.0, 1.2, 1.0, 1.0, 0.7];

/// What a match aims at: luma quantiles, mean Oklab a and b, mean chroma.
struct Target {
    q: Vec<f32>,
    ab: [f32; 2],
    chroma: f32,
}

/// Luma quantiles over every pixel; color balance and chroma over the pixels that carry color
/// (`blown[i]` marks blown whites, which don't).
fn target(px: &[[f32; 3]], blown: &[bool]) -> Target {
    let mut l: Vec<f32> = px.iter().map(|&c| luma(c)).collect();
    let q = quantiles(&mut l, &MATCH_Q);
    let mut ab = [0.0f64; 2];
    let mut ch = 0.0f64;
    let mut n = 0usize;
    for (&c, _) in px.iter().zip(blown).filter(|(_, b)| !**b) {
        let lab = lab_of(c);
        ab[0] += lab[1] as f64;
        ab[1] += lab[2] as f64;
        ch += lab[1].hypot(lab[2]) as f64;
        n += 1;
    }
    let n = n.max(1) as f64;
    Target { q, ab: [(ab[0] / n) as f32, (ab[1] / n) as f32], chroma: (ch / n) as f32 }
}

/// Mean Oklab chroma of the pixels marked in `mask` (0 when there are none).
fn masked_chroma(px: &[[f32; 3]], mask: &[bool]) -> f32 {
    let v: Vec<f32> = px.iter().zip(mask).filter(|(_, m)| **m).map(|(c, _)| {
        let l = lab_of(*c);
        l[1].hypot(l[2])
    }).collect();
    if v.is_empty() { 0.0 } else { v.iter().sum::<f32>() / v.len() as f32 }
}

/// Fit Basic Correction so `source` (the clip's media) looks like `reference` (display values
/// of the reference as graded).
pub fn match_color(source: &Pool, reference: &Pool) -> Result<MatchResult, String> {
    if source.px.len() < 64 || reference.px.len() < 64 {
        return Err("not enough picture to measure in the clip or the reference".into());
    }
    let refl = Look::of(reference);
    let before = Look::of(source);
    let ref_blown: Vec<bool> = reference.px.iter().map(blown_white).collect();
    let want = target(&reference.px, &ref_blown);
    // Blown whites in the clip were white: they stay out of the color targets and must stay
    // white (an exposure or white balance move can't bring their color back).
    let blown: Vec<bool> = source.px.iter().map(blown_white).collect();
    let has_blown = blown.iter().filter(|b| **b).count() * 50 >= source.px.len();
    let params_of = |x: &[f32], sat: f32| BasicParams {
        temperature: x[0],
        tint: x[1],
        exposure: x[2],
        contrast: x[3],
        highlights: x[4],
        shadows: x[5],
        whites: x[6],
        blacks: x[7],
        saturation: sat,
        vibrance: 0.0,
    };
    // 1. White balance: put the clip's mean Oklab a/b on the reference's, keeping blown whites
    // white. A coarse grid over both sliders first (the blown-white term is steep, a local
    // search alone gets stuck), on a subsample, then a local refine on every pixel.
    // 2. Tones with that white balance: exposure, contrast, highlights, shadows, whites and
    // blacks fit the luma quantiles.
    // 3. Saturation only answers "how colorful" (fitting it with the rest, draining the color
    // is the cheapest way to shrink a cast white balance can't reach, and jerseys go gray).
    let step = source.px.len().div_ceil(3000).max(1);
    let sub: Vec<[f32; 3]> = source.px.iter().step_by(step).copied().collect();
    let sub_blown: Vec<bool> = blown.iter().step_by(step).copied().collect();
    let wb_cost = |px: &[[f32; 3]], bl: &[bool], t: [f32; 2]| -> Vec<f32> {
        let wbm = white_balance(t[0] as f64, t[1] as f64);
        let m = BasicModel::new(&BasicParams { temperature: t[0], tint: t[1], ..Default::default() });
        let g: Vec<[f32; 3]> = px.iter().map(|&c| m.apply(c).map(|v| v.clamp(0.0, 1.0))).collect();
        let got = target(&g, bl);
        // Blown whites at a fixed brightness: the exposure cut that comes next brings them under
        // white, where a clamp here would have hidden their tint.
        let blown_tint = if has_blown {
            let v: Vec<f32> = px.iter().zip(bl).filter(|(_, b)| **b).map(|(c, _)| {
                let ab = chroma_ab(apply_m3(&wbm, srgb_to_linear3(*c)));
                ab[0].hypot(ab[1])
            }).collect();
            v.iter().sum::<f32>() / v.len().max(1) as f32
        } else {
            0.0
        };
        vec![
            (got.ab[0] - want.ab[0]) / 0.002,
            (got.ab[1] - want.ab[1]) / 0.002,
            (blown_tint - 0.004).max(0.0) / 0.0003,
            t[0] / 200.0,
            t[1] / 200.0,
        ]
    };
    let sq = |r: &[f32]| r.iter().map(|v| v * v).sum::<f32>();
    let mut best = ([0.0f32, 0.0], f32::MAX);
    for ti in (-100..=100).step_by(10) {
        for ni in (-100..=100).step_by(10) {
            let t = [ti as f32, ni as f32];
            let c = sq(&wb_cost(&sub, &sub_blown, t));
            if c < best.1 {
                best = (t, c);
            }
        }
    }
    let mut wb = vec![best.0[0], best.0[1]];
    least_squares(&|x: &[f32]| wb_cost(&source.px, &blown, [x[0], x[1]]), &mut wb, &[-100.0, -100.0], &[100.0, 100.0], &[1.0, 1.0], 20);
    let f = |x: &[f32]| -> Vec<f32> {
        let full = [wb[0], wb[1], x[0], x[1], x[2], x[3], x[4], x[5]];
        let m = BasicModel::new(&params_of(&full, 100.0));
        let g: Vec<[f32; 3]> = source.px.iter().map(|&c| m.apply(c).map(|v| v.clamp(0.0, 1.0))).collect();
        let got = target(&g, &blown);
        let mut r: Vec<f32> = (0..MATCH_Q.len()).map(|i| (got.q[i] - want.q[i]) / 0.01 * MATCH_QW[i]).collect();
        r.push(if has_blown { (masked_chroma(&g, &blown) - 0.012).max(0.0) / 0.001 } else { 0.0 });
        r.extend([x[0] / 3.0, x[1] / 100.0, x[2] / 100.0, x[3] / 100.0, x[4] / 100.0, x[5] / 100.0]);
        r
    };
    let mut tone = vec![0.0f32; 6];
    least_squares(&f, &mut tone, &[-3.0, -60.0, -80.0, -80.0, -80.0, -80.0], &[3.0, 80.0, 80.0, 80.0, 80.0, 80.0], &[0.04, 2.0, 3.0, 3.0, 3.0, 3.0], 40);
    let x = vec![wb[0], wb[1], tone[0], tone[1], tone[2], tone[3], tone[4], tone[5]];
    let toned = source.graded(|c| BasicModel::new(&params_of(&x, 100.0)).apply(c));
    let got = target(&toned.px, &blown);
    let sat = (100.0 * want.chroma.max(1e-4) / got.chroma.max(1e-4)).clamp(80.0, 125.0);
    let params = params_of(&x, sat).rounded();
    let graded = source.graded(|c| BasicModel::new(&params).apply(c));
    let mut notes = Vec::new();
    let gs = graded.stats();
    let rs = reference.stats();
    let off = (gs.lab_mean[0] - rs.lab_mean[0]).abs() > 0.02
        || (gs.lab_mean[1] - rs.lab_mean[1]).abs() > 0.006
        || (gs.lab_mean[2] - rs.lab_mean[2]).abs() > 0.006
        || (gs.lab_std[0] / rs.lab_std[0].max(1e-4)).ln().abs() > 0.12
        || (gs.lab_std[1].max(1e-3) / rs.lab_std[1].max(1e-3)).ln().abs() > 0.25
        || (gs.lab_std[2].max(1e-3) / rs.lab_std[2].max(1e-3)).ln().abs() > 0.25;
    // The residual, at the most amount that keeps blown whites white.
    let mut residual = None;
    let mut after = Look::of(&graded);
    if off {
        let mut v = match_params(&gs, &rs);
        v.push(("match_luma", Value::Bool(true)));
        let blown_before = masked_chroma(&graded.px, &blown).max(0.007);
        for amount in [100.0f32, 75.0, 50.0, 25.0] {
            let res = graded.graded(match_model(&v, amount));
            if has_blown && masked_chroma(&res.px, &blown) > blown_before {
                continue;
            }
            let mut v2 = v.clone();
            v2.push(("amount", Value::Float(amount as f64)));
            notes.push(if amount == 100.0 {
                "Basic Correction got most of the way; a Match Color effect after it closes the rest".to_string()
            } else {
                format!("a Match Color effect at {amount:.0}% after Basic Correction closes most of the rest (more would tint the blown whites)")
            });
            after = Look::of(&res);
            residual = Some(v2);
            break;
        }
    }
    Ok(MatchResult { params, residual, before, after, reference: refl, notes })
}

// ---- Which frames to sample ------------------------------------------------------------------

/// Frames sampled per clip.
pub const SAMPLES: usize = 5;

/// Where to sample a clip: up to `n` item-local times spread over it (at the middle of `n`
/// equal parts), with `playhead` (item-local) replacing the nearest one so the frame on screen
/// always counts. Returns (item-local, source) pairs; empty for items without media.
pub fn sample_times(item: &Item, playhead: Option<Time>, n: usize) -> Vec<(Time, Time)> {
    if !matches!(item.kind, ItemKind::Media { .. }) || item.duration <= Time::ZERO {
        return Vec::new();
    }
    let n = n.max(1);
    let mut local: Vec<Time> = (0..n).map(|i| item.duration.scale((i as f64 + 0.5) / n as f64)).collect();
    if let Some(p) = playhead.filter(|p| *p >= Time::ZERO && *p < item.duration) {
        let near = (0..n).min_by_key(|&i| (local[i] - p).abs()).unwrap_or(0);
        local[near] = p;
    }
    local.into_iter().filter_map(|t| item.source_time(t).map(|s| (t, s.max(Time::ZERO)))).collect()
}

/// The media an item shows (None for titles, nests, multicam and the like).
pub fn item_media(item: &Item) -> Option<MediaId> {
    match &item.kind {
        ItemKind::Media { media, .. } => Some(*media),
        _ => None,
    }
}

mod plan;
pub use plan::*;

#[cfg(test)]
mod tests;
