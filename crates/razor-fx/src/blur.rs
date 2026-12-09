//! Blurs and the effects built on a blur: Gaussian, Fast Box, Directional, Radial, Sharpen,
//! Unsharp Mask, Glow and Drop Shadow.
//!
//! Big blurs run on a downsampled copy: each halving is a 4-tap [1 3 3 1] tent, the Gaussian then runs at
//! a level where sigma is 2 to 4 texels, and the result is upsampled bilinearly. The variance
//! the downsample and upsample add is subtracted from the kernel, so the blur width matches the
//! full-resolution Gaussian. Cost stays flat from radius 10 to radius 500.

use crate::ids;
use crate::kit::{Kit, Prog, Samp};
use crate::params::Params;
use razor_core::ResolvedEffect;
use razor_gpu::{Frame, PassCtx, VideoPass};
use std::sync::Arc;

pub(crate) fn scale_of(ctx: &PassCtx) -> f32 {
    if ctx.scale > 0.0 && ctx.scale.is_finite() { ctx.scale } else { 1.0 }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BlurReq {
    /// Sigma (Gaussian) or half-width (box) in texels of the input, per axis. 0 = no blur.
    pub sx: f32,
    pub sy: f32,
    pub boxy: bool,
    pub iterations: u32,
    /// Outside the frame counts as transparent instead of repeating the edge pixels.
    pub transparent: bool,
    /// Input is gamma-encoded (convert to linear while reading).
    pub lin_in: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum BlurOut<'a> {
    /// Write the gamma-encoded result into this frame.
    Gamma(&'a Frame),
    /// Return a pooled linear-light frame (possibly smaller than the input; sample it
    /// bilinearly). The caller puts it back in the pool.
    Linear,
}

/// Number of halvings and the kernel size left at that level, for one axis. `lin_in`: the
/// first halving linearizes and uses a 2-texel box instead of the [1 3 3 1] tent.
pub(crate) fn plan_axis(s: f32, boxy: bool, dim: u32, lin_in: bool) -> (u32, f32) {
    if s <= 0.0 {
        return (0, 0.0);
    }
    let max_k = {
        let mut k = 0;
        while (dim >> (k + 1)) >= 8 && k < 10 {
            k += 1;
        }
        k
    };
    if boxy {
        if s <= 8.0 {
            return (0, s);
        }
        let k = ((s / 8.0).log2().ceil() as u32).min(max_k);
        return (k, s / (1u32 << k) as f32);
    }
    if s < 4.0 {
        return (0, s);
    }
    let k = ((s / 2.0).log2().floor() as u32).min(max_k);
    (k, level_sigma(s, k, lin_in))
}

/// Sigma left to apply at level `k` (in that level's texels) so the total matches `s`: each
/// [1 3 3 1] downsample tent adds 0.75 texel^2 (in the texels it reads), the linearizing 2-texel
/// first box 0.25, and the final bilinear upsample about 1/6 of a level texel^2.
pub(crate) fn level_sigma(s: f32, k: u32, lin_in: bool) -> f32 {
    if k == 0 {
        return s;
    }
    let f = (1u32 << k) as f32;
    let first = if lin_in { 0.25 } else { 0.75 };
    let pre = first + 0.75 * (f * f - 4.0) / 3.0 + f * f / 6.0;
    ((s * s - pre).max(0.25)).sqrt() / f
}

/// Level uv per base pixel for reading a downsampled `level` of a `base`-sized frame from a
/// base-sized target (see `level_uv` in blur.wgsl): level texel j sits on base pixel f(j + 0.5)
/// with f the power of two between them, which is not base / level size when a size was odd.
pub(crate) fn level_scale(base: &Frame, level: &Frame) -> [f32; 2] {
    let axis = |b: u32, l: u32| {
        let f = (b as f32 / l.max(1) as f32).log2().round().exp2();
        1.0 / (f * l.max(1) as f32)
    };
    [axis(base.width, level.width), axis(base.height, level.height)]
}

fn taps(s: f32, boxy: bool) -> f32 {
    if boxy { (s + 0.5).ceil().clamp(1.0, 40.0) } else { (s * 3.0).ceil().clamp(1.0, 32.0) }
}

/// Blur `input` per `req`. Returns the pooled linear frame for `BlurOut::Linear`.
pub(crate) fn blur(kit: &Kit, ctx: &mut PassCtx, input: &Frame, req: &BlurReq, out: BlurOut) -> Option<Frame> {
    let (kx, sxk) = plan_axis(req.sx, req.boxy, input.width, req.lin_in);
    let (ky, syk) = plan_axis(req.sy, req.boxy, input.height, req.lin_in);
    let steps = kx.max(ky);
    let trans = if req.transparent { 1.0 } else { 0.0 };
    let mut lin = req.lin_in;
    let mut cur: Option<Frame> = None;
    let (mut w, mut h) = (input.width, input.height);
    for i in 0..steps {
        let hx = i < kx;
        let hy = i < ky;
        if hx {
            w = w.div_ceil(2).max(1);
        }
        if hy {
            h = h.div_ceil(2).max(1);
        }
        let t = ctx.pool.get(ctx.gpu, w, h);
        let src = cur.as_ref().unwrap_or(input);
        let p = [[hx as u32 as f32, hy as u32 as f32, lin as u32 as f32, trans]];
        kit.draw(ctx.encoder, Prog::Down, &t, src, src, Samp::Linear, &p);
        lin = false;
        if let Some(old) = cur.replace(t) {
            ctx.pool.put(old);
        }
    }
    let iters = req.iterations.max(1);
    let mut axes: [(bool, f32); 10] = [(false, 0.0); 10];
    let mut n_axes = 0;
    for _ in 0..iters.min(5) {
        if sxk > 0.0 {
            axes[n_axes] = (true, sxk);
            n_axes += 1;
        }
        if syk > 0.0 {
            axes[n_axes] = (false, syk);
            n_axes += 1;
        }
    }
    let full_res = steps == 0;
    let mut written = false;
    for (j, &(horizontal, s)) in axes[..n_axes].iter().enumerate() {
        let last = j + 1 == n_axes;
        let direct = last && full_res && matches!(out, BlurOut::Gamma(_));
        let src = cur.as_ref().unwrap_or(input);
        let stp = if horizontal { [1.0 / src.width as f32, 0.0] } else { [0.0, 1.0 / src.height as f32] };
        let p = [
            [stp[0], stp[1], s, taps(s, req.boxy)],
            [req.boxy as u32 as f32, lin as u32 as f32, direct as u32 as f32, trans],
        ];
        if direct {
            if let BlurOut::Gamma(o) = out {
                kit.draw(ctx.encoder, Prog::Sep, o, src, src, Samp::Linear, &p);
                written = true;
            }
        } else {
            let t = ctx.pool.get(ctx.gpu, src.width, src.height);
            kit.draw(ctx.encoder, Prog::Sep, &t, src, src, Samp::Linear, &p);
            if let Some(old) = cur.replace(t) {
                ctx.pool.put(old);
            }
        }
        lin = false;
    }
    match out {
        BlurOut::Gamma(o) => {
            if !written {
                match cur.take() {
                    Some(level) => {
                        let sc = level_scale(input, &level);
                        kit.draw(ctx.encoder, Prog::Up, o, &level, &level, Samp::Linear, &[[sc[0], sc[1], 0.0, 0.0]]);
                        ctx.pool.put(level);
                    }
                    None => kit.copy(ctx.encoder, input, o),
                }
            } else if let Some(level) = cur.take() {
                ctx.pool.put(level);
            }
            None
        }
        BlurOut::Linear => {
            if cur.is_none() || lin {
                // Nothing to blur: still hand back a linear copy.
                let src_is_input = cur.is_none();
                let t = ctx.pool.get(ctx.gpu, w, h);
                {
                    let src = cur.as_ref().unwrap_or(input);
                    kit.draw(ctx.encoder, Prog::Down, &t, src, src, Samp::Linear, &[[0.0, 0.0, lin as u32 as f32, trans]]);
                }
                if !src_is_input {
                    if let Some(old) = cur.take() {
                        ctx.pool.put(old);
                    }
                }
                return Some(t);
            }
            cur
        }
    }
}

pub struct BlurFx {
    kit: Arc<Kit>,
}

impl BlurFx {
    pub(crate) fn new(kit: Arc<Kit>) -> BlurFx {
        BlurFx { kit }
    }
}

pub(crate) const KINDS: &[&str] = &[
    ids::GAUSSIAN_BLUR,
    ids::BOX_BLUR,
    ids::DIRECTIONAL_BLUR,
    ids::RADIAL_BLUR,
    ids::SHARPEN,
    ids::UNSHARP_MASK,
    ids::GLOW,
    ids::DROP_SHADOW,
];

impl VideoPass for BlurFx {
    fn kinds(&self) -> &'static [&'static str] {
        KINDS
    }

    fn apply(&self, ctx: &mut PassCtx, effect: &ResolvedEffect, input: &Frame, output: &Frame) -> anyhow::Result<()> {
        let kit = &*self.kit;
        let p = Params::new(&effect.kind, &effect.params);
        let sc = scale_of(ctx);
        let (w, h) = (output.width as f32, output.height as f32);
        match effect.kind.as_str() {
            ids::GAUSSIAN_BLUR | ids::BOX_BLUR => {
                let boxy = effect.kind == ids::BOX_BLUR;
                let r = p.f("radius").max(0.0) * sc;
                // Gaussian: the radius is where the blur fades out (3 sigma).
                let s = if boxy { r } else { r / 3.0 };
                let (sx, sy) = match p.s("direction") {
                    "horizontal" => (s, 0.0),
                    "vertical" => (0.0, s),
                    _ => (s, s),
                };
                if s < 0.15 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let req = BlurReq {
                    sx,
                    sy,
                    boxy,
                    iterations: if boxy { p.f("iterations").round().clamp(1.0, 5.0) as u32 } else { 1 },
                    transparent: !p.b("repeat_edges"),
                    lin_in: true,
                };
                blur(kit, ctx, input, &req, BlurOut::Gamma(output));
            }
            ids::DIRECTIONAL_BLUR => {
                let len = p.f("length").max(0.0) * sc;
                let a = p.f("angle").to_radians();
                if len < 0.5 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let v = [a.cos() * len / w, a.sin() * len / h];
                line_blur(kit, ctx, input, output, v, len);
            }
            ids::RADIAL_BLUR => {
                let spin = p.s("type") == "spin";
                let amount = p.f("amount").max(0.0);
                let c = p.v2("center");
                let pic = ctx.picture();
                let cpx = [pic[0] + c[0] * pic[2], pic[1] + c[1] * pic[3]];
                let far = [[0.0, 0.0], [w, 0.0], [0.0, h], [w, h]]
                    .iter()
                    .map(|q: &[f32; 2]| ((q[0] - cpx[0]).powi(2) + (q[1] - cpx[1]).powi(2)).sqrt())
                    .fold(0.0f32, f32::max);
                let amt = if spin { amount.min(360.0).to_radians() } else { (amount / 100.0).min(0.95) };
                let disp = amt * far;
                if disp < 0.5 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let n = disp.sqrt().ceil().clamp(4.0, 32.0);
                let mode = spin as u32 as f32;
                let tmp = ctx.pool.get(ctx.gpu, input.width, input.height);
                kit.draw(ctx.encoder, Prog::Radial, &tmp, input, input, Samp::Linear, &[[cpx[0], cpx[1], mode, n], [amt, 1.0, 0.0, 0.0]]);
                kit.draw(ctx.encoder, Prog::Radial, output, &tmp, &tmp, Samp::Linear, &[[cpx[0], cpx[1], mode, n], [amt / n, 0.0, 1.0, 0.0]]);
                ctx.pool.put(tmp);
            }
            ids::SHARPEN => {
                let amount = p.f("amount") / 100.0;
                if amount.abs() < 0.001 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                kit.draw(ctx.encoder, Prog::Sharpen, output, input, input, Samp::Linear, &[[amount, 0.0, 0.0, 0.0]]);
            }
            ids::UNSHARP_MASK => {
                let amount = p.f("amount") / 100.0;
                let sigma = p.f("radius").max(0.0) * sc;
                if amount.abs() < 0.001 || sigma < 0.15 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let req = BlurReq { sx: sigma, sy: sigma, boxy: false, iterations: 1, transparent: false, lin_in: true };
                let level = blur(kit, ctx, input, &req, BlurOut::Linear).expect("linear blur");
                let ls = level_scale(input, &level);
                kit.draw(ctx.encoder, Prog::Usm, output, input, &level, Samp::Linear, &[[amount, p.f("threshold") / 100.0, 0.0, 0.0], [ls[0], ls[1], 0.0, 0.0]]);
                ctx.pool.put(level);
            }
            ids::GLOW => {
                let thr = srgb_to_linear(p.f("threshold").clamp(0.0, 100.0) / 100.0);
                let sigma = p.f("radius").max(0.0) * sc / 3.0;
                let k = p.f("intensity").max(0.0) / 100.0;
                let tint = p.color("color");
                if k < 0.001 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let half = ctx.pool.get(ctx.gpu, input.width.div_ceil(2), input.height.div_ceil(2));
                kit.draw(ctx.encoder, Prog::Bright, &half, input, input, Samp::Linear, &[[thr, thr * 0.5 + 0.02, 0.0, 0.0]]);
                let req = BlurReq { sx: sigma / 2.0, sy: sigma / 2.0, boxy: false, iterations: 1, transparent: true, lin_in: false };
                let level = if sigma / 2.0 >= 0.15 { blur(kit, ctx, &half, &req, BlurOut::Linear) } else { None };
                let g = level.as_ref().unwrap_or(&half);
                let t = [srgb_to_linear(tint.r), srgb_to_linear(tint.g), srgb_to_linear(tint.b), k];
                let ls = level_scale(input, g);
                kit.draw(ctx.encoder, Prog::Glow, output, input, g, Samp::Linear, &[t, [ls[0], ls[1], 0.0, 0.0]]);
                if let Some(l) = level {
                    ctx.pool.put(l);
                }
                ctx.pool.put(half);
            }
            ids::DROP_SHADOW => {
                let color = p.color("color");
                let opacity = (p.f("opacity") / 100.0).clamp(0.0, 1.0) * color.a;
                if opacity <= 0.0 && !p.b("shadow_only") {
                    // An invisible shadow under the picture: skip the shadow passes and blur.
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let dir = p.f("direction").to_radians();
                let dist = p.f("distance") * sc;
                let sigma = p.f("softness").max(0.0) * sc / 2.0;
                let off = [dir.sin() * dist / w, -dir.cos() * dist / h];
                // A soft shadow doesn't need full resolution: build it at half size (the
                // bilinear tap there averages 2x2) and blur half as far.
                let half = sigma >= 2.0;
                let (sw, sh) = if half { (input.width.div_ceil(2), input.height.div_ceil(2)) } else { (input.width, input.height) };
                let sigma = if half { sigma / 2.0 } else { sigma };
                let src = ctx.pool.get(ctx.gpu, sw, sh);
                kit.draw(ctx.encoder, Prog::ShadowSrc, &src, input, input, Samp::Linear, &[[off[0], off[1], if half { 2.0 } else { 1.0 }, 0.0]]);
                let req = BlurReq { sx: sigma, sy: sigma, boxy: false, iterations: 1, transparent: true, lin_in: false };
                let level = if sigma >= 0.15 { blur(kit, ctx, &src, &req, BlurOut::Linear) } else { None };
                let s = level.as_ref().unwrap_or(&src);
                let ls = level_scale(input, s);
                kit.draw(
                    ctx.encoder,
                    Prog::Shadow,
                    output,
                    input,
                    s,
                    Samp::Linear,
                    &[[color.r, color.g, color.b, opacity], [p.b("shadow_only") as u32 as f32, 0.0, ls[0], ls[1]]],
                );
                if let Some(l) = level {
                    ctx.pool.put(l);
                }
                ctx.pool.put(src);
            }
            other => anyhow::bail!("razor-fx blur pass got {other}"),
        }
        Ok(())
    }
}

/// Box blur along a line `v` (uv units, centered on the pixel), `len` pixels long, in linear light.
/// Two passes of n taps each give n * n samples, so long streaks stay smooth.
fn line_blur(kit: &Kit, ctx: &mut PassCtx, input: &Frame, output: &Frame, v: [f32; 2], len: f32) {
    let n = len.sqrt().ceil().clamp(4.0, 32.0);
    if len <= n {
        let m = len.ceil().max(2.0);
        let p = [[v[0] / m, v[1] / m, m, -(m - 1.0) * 0.5], [1.0, 1.0, 0.0, 0.0]];
        kit.draw(ctx.encoder, Prog::Line, output, input, input, Samp::Linear, &p);
        return;
    }
    let tmp = ctx.pool.get(ctx.gpu, input.width, input.height);
    let p1 = [[v[0] / n, v[1] / n, n, -(n - 1.0) * 0.5], [1.0, 0.0, 0.0, 0.0]];
    kit.draw(ctx.encoder, Prog::Line, &tmp, input, input, Samp::Linear, &p1);
    let nn = n * n;
    let p2 = [[v[0] / nn, v[1] / nn, n, -(n - 1.0) * 0.5], [0.0, 1.0, 0.0, 0.0]];
    kit.draw(ctx.encoder, Prog::Line, output, &tmp, &tmp, Samp::Linear, &p2);
    ctx.pool.put(tmp);
}

pub(crate) fn srgb_to_linear(x: f32) -> f32 {
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_blurs_stay_full_res() {
        assert_eq!(plan_axis(3.0, false, 1080, true), (0, 3.0));
        assert_eq!(plan_axis(0.0, false, 1080, true).0, 0);
        assert_eq!(plan_axis(6.0, true, 1080, true), (0, 6.0));
    }

    #[test]
    fn big_blurs_downsample_and_keep_their_width() {
        for lin_in in [false, true] {
            for s in [4.0f32, 9.0, 20.0, 60.0, 170.0] {
                let (k, sk) = plan_axis(s, false, 1920, lin_in);
                assert!(k >= 1, "sigma {s} should downsample");
                assert!((1.5..4.5).contains(&sk), "sigma {s}: level sigma {sk}");
                // Rebuild the total variance level by level.
                let mut var = if lin_in { 0.25 } else { 0.75 };
                for l in 1..k {
                    var += 0.75 * 4f32.powi(l as i32);
                }
                let f = (1u32 << k) as f32;
                var += f * f / 6.0 + (sk * f).powi(2);
                assert!((var.sqrt() - s).abs() < 0.01 * s + 0.01, "sigma {s} rebuilt as {}", var.sqrt());
            }
        }
    }

    #[test]
    fn downsampling_stops_at_small_textures() {
        let (k, _) = plan_axis(400.0, false, 64, true);
        assert!(64 >> k >= 8);
    }
}
