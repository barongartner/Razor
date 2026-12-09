//! Transform (for adjustment layers), Mirror, Lens Distortion and Stabilize.

use crate::blur::scale_of;
use crate::ids;
use crate::kit::{Kit, Prog, Samp};
use crate::params::Params;
use crate::stabilize::{self, CameraPath, Correction, Target};
use razor_core::ResolvedEffect;
use razor_gpu::{Frame, PassCtx, VideoPass};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

/// Output pixel to source pixel: s = m * o + t.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Affine {
    pub m: [[f32; 2]; 2],
    pub t: [f32; 2],
}

impl Affine {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn apply(&self, o: [f32; 2]) -> [f32; 2] {
        [self.m[0][0] * o[0] + self.m[0][1] * o[1] + self.t[0], self.m[1][0] * o[0] + self.m[1][1] * o[1] + self.t[1]]
    }
}

/// Inverse of "scale by (sx, sy) about the anchor, rotate clockwise by `deg`, put the anchor at `pos`"
/// (all in pixels).
pub(crate) fn inverse_placement(anchor: [f32; 2], pos: [f32; 2], sx: f32, sy: f32, deg: f32) -> Affine {
    let (s, c) = deg.to_radians().sin_cos();
    let m = [[c / sx, s / sx], [-s / sy, c / sy]];
    let t = [anchor[0] - (m[0][0] * pos[0] + m[0][1] * pos[1]), anchor[1] - (m[1][0] * pos[0] + m[1][1] * pos[1])];
    Affine { m, t }
}

struct Loaded {
    path: String,
    mtime: Option<SystemTime>,
    checked: Instant,
    data: Option<Arc<CameraPath>>,
    /// Cover zoom per (sigma bits, locked, strength bits, w, h).
    covers: Vec<((u64, bool, u64, u32, u32), f64)>,
}

pub struct DistortFx {
    kit: Arc<Kit>,
    paths: Mutex<Vec<Loaded>>,
}

impl DistortFx {
    pub(crate) fn new(kit: Arc<Kit>) -> DistortFx {
        DistortFx { kit, paths: Mutex::new(Vec::new()) }
    }

    fn draw_affine(&self, ctx: &mut PassCtx, input: &Frame, output: &Frame, a: Affine, crop: [f32; 4], flip: [bool; 2], px_scale: f32) {
        // Nothing moves (an untouched Transform, a still Stabilize frame): copy, no shader.
        let near = |x: f32, y: f32| (x - y).abs() < 1e-4;
        let identity = near(a.m[0][0], 1.0) && near(a.m[1][1], 1.0) && near(a.m[0][1], 0.0) && near(a.m[1][0], 0.0) && near(a.t[0], 0.0) && near(a.t[1], 0.0);
        let uncropped = crop[0] <= 0.0 && crop[1] <= 0.0 && crop[2] >= input.width as f32 && crop[3] >= input.height as f32;
        if identity && uncropped && flip == [false, false] && (input.width, input.height) == (output.width, output.height) {
            self.kit.copy(ctx.encoder, input, output);
            return;
        }
        let px = px_scale.abs().max(1e-6);
        let params = [
            [a.m[0][0], a.m[0][1], a.t[0], px.min(64.0)],
            [a.m[1][0], a.m[1][1], a.t[1], (px < 0.67) as u32 as f32],
            crop,
            [flip[0] as u32 as f32, flip[1] as u32 as f32, 0.0, 0.0],
        ];
        self.kit.draw(ctx.encoder, Prog::Affine, output, input, input, Samp::Linear, &params);
    }

    /// Stabilize correction for this frame, in output pixels, plus the zoom that hides the edges.
    fn stabilize(&self, p: &Params, t: f64, w: f32, h: f32, sc: f32) -> Option<(Correction, f64)> {
        let path = p.s("data");
        if path.is_empty() {
            return None;
        }
        let mut cache = self.paths.lock().unwrap_or_else(|e| e.into_inner());
        let i = match cache.iter().position(|l| l.path == path) {
            Some(i) => i,
            None => {
                cache.push(load(path));
                if cache.len() > 16 {
                    cache.remove(0);
                }
                cache.len() - 1
            }
        };
        // Pick up a re-run of the analysis, checking the file at most once a second.
        if cache[i].checked.elapsed().as_secs_f32() > 1.0 {
            let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
            if mtime != cache[i].mtime {
                cache[i] = load(path);
            } else {
                cache[i].checked = Instant::now();
            }
        }
        let entry = &mut cache[i];
        let data = entry.data.clone()?;
        if data.frames.is_empty() {
            return None;
        }
        let sigma = (p.f("smoothing").max(0.0) as f64) / 2.0;
        let locked = p.s("mode") == "locked";
        let target = if locked { Target::Locked } else { Target::Smooth(sigma) };
        let strength = (p.f("strength") as f64 / 100.0).clamp(0.0, 1.0);
        let c = stabilize::correction(&data, t, target, strength);
        // Analysis pixels to output pixels.
        let (kx, ky) = match data.size {
            Some((aw, ah)) => (w as f64 / aw, h as f64 / ah),
            None => (sc as f64, sc as f64),
        };
        let c = Correction { tx: c.tx * kx, ty: c.ty * ky, ..c };
        let cover = if p.b("auto_zoom") {
            let key = (sigma.to_bits(), locked, strength.to_bits(), w as u32, h as u32);
            match entry.covers.iter().find(|(k, _)| *k == key) {
                Some((_, z)) => *z,
                None => {
                    // Cover zoom is computed in analysis pixels, where the aspect is the same.
                    let (aw, ah) = data.size.unwrap_or((w as f64 / sc as f64, h as f64 / sc as f64));
                    let z = stabilize::clip_cover_zoom(&data, target, strength, aw, ah);
                    entry.covers.push((key, z));
                    z
                }
            }
        } else {
            1.0
        };
        Some((c, cover))
    }
}

fn load(path: &str) -> Loaded {
    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let data = std::fs::read_to_string(path).ok().and_then(|s| CameraPath::parse(&s).ok()).map(Arc::new);
    Loaded { path: path.to_string(), mtime, checked: Instant::now(), data, covers: Vec::new() }
}

pub(crate) const KINDS: &[&str] = &[ids::TRANSFORM, ids::MIRROR, ids::LENS_DISTORTION, ids::STABILIZE];

impl VideoPass for DistortFx {
    fn kinds(&self) -> &'static [&'static str] {
        KINDS
    }

    fn apply(&self, ctx: &mut PassCtx, effect: &ResolvedEffect, input: &Frame, output: &Frame) -> anyhow::Result<()> {
        let kit = &*self.kit;
        let p = Params::new(&effect.kind, &effect.params);
        let sc = scale_of(ctx);
        let (w, h) = (output.width as f32, output.height as f32);
        let (iw, ih) = (input.width as f32, input.height as f32);
        match effect.kind.as_str() {
            ids::TRANSFORM => {
                let s = p.f("scale") / 100.0;
                let sx = s * p.f("scale_x") / 100.0;
                let sy = s * p.f("scale_y") / 100.0;
                let pos = p.v2("position");
                let anchor = p.v2("anchor");
                let crop = [
                    p.f("crop_left").clamp(0.0, 100.0) / 100.0 * iw,
                    p.f("crop_top").clamp(0.0, 100.0) / 100.0 * ih,
                    iw - p.f("crop_right").clamp(0.0, 100.0) / 100.0 * iw,
                    ih - p.f("crop_bottom").clamp(0.0, 100.0) / 100.0 * ih,
                ];
                if sx.abs() < 1e-5 || sy.abs() < 1e-5 {
                    // Scaled to nothing: an empty frame.
                    self.draw_affine(ctx, input, output, Affine { m: [[1.0, 0.0], [0.0, 1.0]], t: [0.0, 0.0] }, [0.0, 0.0, -1.0, -1.0], [false, false], 1.0);
                    return Ok(());
                }
                // The input fills the frame, so `fit` changes nothing here; map source pixels
                // onto output pixels when the sizes differ.
                let (fx, fy) = (w / iw, h / ih);
                let a = inverse_placement([anchor[0] * iw, anchor[1] * ih], [pos[0] * w, pos[1] * h], sx * fx, sy * fy, p.f("rotation"));
                self.draw_affine(ctx, input, output, a, crop, [p.b("flip_h"), p.b("flip_v")], (sx * fx).abs().min((sy * fy).abs()));
            }
            ids::MIRROR => {
                let pic = ctx.picture();
                let c = p.v2("center");
                let a = p.f("angle").to_radians();
                kit.draw(ctx.encoder, Prog::Mirror, output, input, input, Samp::Mirror, &[[pic[0] + c[0] * pic[2], pic[1] + c[1] * pic[3], a.cos(), a.sin()]]);
            }
            ids::LENS_DISTORTION => {
                let amount = (p.f("curvature") / 100.0).clamp(-1.0, 1.0);
                if amount.abs() < 1e-4 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let k = if amount > 0.0 { amount * 0.5 } else { amount * 0.3 };
                let c = p.v2("center");
                let pic = ctx.picture();
                let hd = 0.5 * (pic[2] * pic[2] + pic[3] * pic[3]).sqrt();
                let fill = if p.b("fill") && k > 0.0 { 1.0 / (1.0 + k) } else { 1.0 };
                kit.draw(ctx.encoder, Prog::Lens, output, input, input, Samp::Linear, &[[pic[0] + c[0] * pic[2], pic[1] + c[1] * pic[3], k, 1.0 / hd], [fill, 0.0, 0.0, 0.0]]);
            }
            ids::STABILIZE => {
                // Media time when the compositor provides it, else item-local time (right for
                // clips that start at their media's first frame and play at 1x).
                let t = effect.params.get("_source_time").and_then(|v| v.as_f64()).unwrap_or_else(|| ctx.local.secs());
                let Some((c, cover)) = self.stabilize(&p, t, w, h, sc) else {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                };
                let zoom = (c.zoom * cover * (1.0 + p.f("extra_zoom").max(0.0) as f64 / 100.0)) as f32;
                // Picture moves by (tx, ty), turns by angle and scales by zoom about the center.
                let center = [w * 0.5, h * 0.5];
                let a = inverse_placement(
                    [iw * 0.5, ih * 0.5],
                    [center[0] + c.tx as f32, center[1] + c.ty as f32],
                    zoom * w / iw,
                    zoom * h / ih,
                    c.angle as f32,
                );
                self.draw_affine(ctx, input, output, a, [0.0, 0.0, iw, ih], [false, false], zoom);
            }
            other => anyhow::bail!("razor-fx distort pass got {other}"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_inverse_round_trips() {
        let a = inverse_placement([540.0, 960.0], [700.0, 900.0], 0.5, 0.5, 30.0);
        // The anchor lands on the position.
        let s = a.apply([700.0, 900.0]);
        assert!((s[0] - 540.0).abs() < 1e-3 && (s[1] - 960.0).abs() < 1e-3);
        // 100 px right of the position in the output is 200 source px along the rotated axis.
        let s = a.apply([700.0 + 100.0 * 30f32.to_radians().cos(), 900.0 + 100.0 * 30f32.to_radians().sin()]);
        assert!((s[0] - 740.0).abs() < 1e-2 && (s[1] - 960.0).abs() < 1e-2, "{s:?}");
    }

    #[test]
    fn identity_placement() {
        let a = inverse_placement([960.0, 540.0], [960.0, 540.0], 1.0, 1.0, 0.0);
        assert_eq!(a.apply([10.0, 20.0]), [10.0, 20.0]);
    }
}
