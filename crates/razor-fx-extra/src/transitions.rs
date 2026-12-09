//! Transitions. At progress 0 the output is exactly the outgoing frame and at 1 exactly the
//! incoming one (a texture copy, or transparent for a missing side); in between each one is a
//! single draw, or a draw at half size plus an upsample when its motion blur is long enough to
//! hide the lost resolution.

use crate::effects::{scale_of, seed_of};
use crate::ids;
use crate::kit::{linear, premul, Kit, Prog, Samp};
use crate::motion::{ease_in_out, ease_quart, ease_quart_speed, spring};
use crate::params::Params;
use razor_core::Value;
use razor_gpu::{Frame, PassCtx, TransitionPass};
use std::collections::BTreeMap;
use std::f32::consts::PI;
use std::sync::Arc;

pub struct ExtraTransitions {
    kit: Arc<Kit>,
}

impl ExtraTransitions {
    pub(crate) fn new(kit: Arc<Kit>) -> ExtraTransitions {
        ExtraTransitions { kit }
    }
}

pub(crate) const KINDS: &[&str] = &[
    ids::T_WHIP_PAN,
    ids::T_GLITCH,
    ids::T_ZOOM_PUNCH,
    ids::T_SPIN,
    ids::T_LIGHT_LEAK,
    ids::T_FLASH,
    ids::T_SHAPE_WIPE,
    ids::T_DOORS,
    ids::T_INK,
    ids::T_SLIDE_BOUNCE,
    ids::T_FLIP,
];

/// Motion direction in uv for a direction choice ("left" = the picture moves left).
pub(crate) fn motion(dir: &str) -> [f32; 2] {
    match dir {
        "right" => [1.0, 0.0],
        "up" => [0.0, -1.0],
        "down" => [0.0, 1.0],
        _ => [-1.0, 0.0],
    }
}

/// Zoom punch state at progress `p`: (shows B, scale, signed zoom blur).
pub(crate) fn punch_state(p: f32, zoom_in: bool, blur: f32) -> (bool, f32, f32) {
    let to_b = p >= 0.5;
    let q = if to_b { 2.0 * p - 1.0 } else { 2.0 * p };
    if zoom_in {
        if !to_b {
            // Accelerate into the outgoing shot.
            (false, 1.0 + 1.4 * q * q, blur * 0.22 * q)
        } else {
            // Land from big with a small undershoot before settling.
            let r = 1.0 - q;
            (true, 1.0 + 0.9 * r * r * r - 0.035 * (PI * q).sin() * r, blur * 0.22 * r * r)
        }
    } else if !to_b {
        (false, 1.0 / (1.0 + 1.0 * q * q), -blur * 0.18 * q)
    } else {
        let r = 1.0 - q;
        (true, 1.0 / (1.0 + 0.8 * r * r * r) + 0.03 * (PI * q).sin() * r, -blur * 0.18 * r * r)
    }
}

/// Smallest size of `shape` (centered at `c`, rotated by `rot`) that covers the whole w x h
/// frame with `margin` px to spare, found by bisection on the shader's own distance functions.
pub(crate) fn cover_size(shape: u32, c: [f32; 2], rot: f32, w: f32, h: f32, margin: f32) -> f32 {
    let mut pts = Vec::with_capacity(132);
    for i in 0..=32 {
        let f = i as f32 / 32.0;
        pts.extend([[f * w, 0.0], [f * w, h], [0.0, f * h], [w, f * h]]);
    }
    let (s, co) = (rot.sin(), rot.cos());
    let local: Vec<[f32; 2]> = pts
        .iter()
        .map(|q| {
            let d = [q[0] - c[0], q[1] - c[1]];
            [co * d[0] + s * d[1], -s * d[0] + co * d[1]]
        })
        .collect();
    let covers = |r: f32| local.iter().all(|v| sdf(shape, *v, r) < -margin);
    let (mut lo, mut hi) = (0.0f32, (w + h) * 2.0);
    while !covers(hi) {
        hi *= 2.0;
        if hi > 1.0e7 {
            return hi;
        }
    }
    for _ in 0..40 {
        let mid = 0.5 * (lo + hi);
        if covers(mid) { hi = mid } else { lo = mid }
    }
    hi
}

/// CPU copies of the shape distance functions in common.wgsl (pixels, y down).
pub(crate) fn sdf(shape: u32, v: [f32; 2], r: f32) -> f32 {
    let len = |a: [f32; 2]| (a[0] * a[0] + a[1] * a[1]).sqrt();
    let dot = |a: [f32; 2], b: [f32; 2]| a[0] * b[0] + a[1] * b[1];
    match shape {
        1 => (v[0].abs() + v[1].abs() - r) * std::f32::consts::FRAC_1_SQRT_2,
        2 => {
            let k1 = [0.809_017_f32, -0.587_785_24];
            let k2 = [-k1[0], k1[1]];
            let mut p = [v[0].abs(), -v[1]];
            let d1 = dot(k1, p).max(0.0) * 2.0;
            p = [p[0] - d1 * k1[0], p[1] - d1 * k1[1]];
            let d2 = dot(k2, p).max(0.0) * 2.0;
            p = [p[0] - d2 * k2[0], p[1] - d2 * k2[1]];
            p[0] = p[0].abs();
            p[1] -= r;
            let rf = 0.45;
            let ba = [rf * -k1[1], rf * k1[0] - 1.0];
            let hh = (dot(p, ba) / dot(ba, ba)).clamp(0.0, r);
            let q = [p[0] - ba[0] * hh, p[1] - ba[1] * hh];
            len(q) * (p[1] * ba[0] - p[0] * ba[1]).signum()
        }
        3 => {
            let s = 2.0 * r.max(1e-6);
            let p = [(v[0] / s).abs(), -v[1] / s + 0.5];
            let d = if p[1] + p[0] > 1.0 {
                len([p[0] - 0.25, p[1] - 0.75]) - std::f32::consts::SQRT_2 / 4.0
            } else {
                let a = [p[0], p[1] - 1.0];
                let m = 0.5 * (p[0] + p[1]).max(0.0);
                let b = [p[0] - m, p[1] - m];
                dot(a, a).min(dot(b, b)).sqrt() * (p[0] - p[1]).signum()
            };
            d * s
        }
        _ => len(v) - r,
    }
}

impl ExtraTransitions {
    /// Draws `prog` at half size and upsamples into `output` when `half`, else straight in.
    #[allow(clippy::too_many_arguments)]
    fn draw_maybe_half(&self, ctx: &mut PassCtx, half: bool, prog: Prog, output: &Frame, a: &Frame, b: &Frame, samp: Samp, params: &[[f32; 4]]) {
        let kit = &*self.kit;
        if !half {
            kit.draw(ctx.encoder, prog, output, a, b, samp, params);
            return;
        }
        let tmp = ctx.pool.get(ctx.gpu, output.width.div_ceil(2).max(1), output.height.div_ceil(2).max(1));
        kit.draw(ctx.encoder, prog, &tmp, a, b, samp, params);
        kit.draw(ctx.encoder, Prog::Pick, output, &tmp, &tmp, Samp::Linear, &[[0.0; 4]]);
        ctx.pool.put(tmp);
    }
}

impl TransitionPass for ExtraTransitions {
    fn kinds(&self) -> &'static [&'static str] {
        KINDS
    }

    fn apply(
        &self,
        ctx: &mut PassCtx,
        kind: &str,
        params: &BTreeMap<String, Value>,
        progress: f32,
        from: Option<&Frame>,
        to: Option<&Frame>,
        output: &Frame,
    ) -> anyhow::Result<()> {
        let kit = &*self.kit;
        if !KINDS.contains(&kind) {
            anyhow::bail!("razor-fx-extra has no transition {kind}");
        }
        let pr = if progress.is_finite() { progress.clamp(0.0, 1.0) } else { 0.0 };
        // Exact ends.
        if pr <= 0.0 || pr >= 1.0 {
            match if pr <= 0.0 { from } else { to } {
                Some(f) => kit.copy(ctx.encoder, f, output),
                None => kit.draw(ctx.encoder, Prog::Pick, output, &kit.empty, &kit.empty, Samp::Linear, &[[0.0; 4]]),
            }
            return Ok(());
        }
        let p = Params::new(kind, params);
        let a = from.unwrap_or(&kit.empty);
        let b = to.unwrap_or(&kit.empty);
        let sc = scale_of(ctx);
        let (w, h) = (output.width as f32, output.height as f32);
        let hd = 0.5 * (w * w + h * h).sqrt();
        let pct = |name: &str, max: f32| (p.f(name) / 100.0).clamp(0.0, max);
        let mut buf = [[0.0f32; 4]; 4];
        let (prog, n, samp) = match kind {
            ids::T_WHIP_PAN => {
                let m = motion(p.s("direction"));
                let span = pct("blur", 2.0) * 0.07 * ease_quart_speed(pr);
                let span_px = span * if m[0] != 0.0 { w } else { h };
                let half = span_px > 48.0;
                let res_px = if half { span_px * 0.5 } else { span_px };
                let taps = if res_px < 1.0 { 1.0 } else { (res_px / 3.0).ceil().clamp(2.0, 16.0) };
                buf[0] = [m[0], m[1], ease_quart(pr), span];
                buf[1] = [taps, 1.0 + 0.06 * (PI * pr).sin(), 0.0, 0.0];
                self.draw_maybe_half(ctx, half, Prog::WhipPan, output, a, b, Samp::Linear, &buf[..2]);
                return Ok(());
            }
            ids::T_GLITCH => {
                let env = (PI * pr).sin().powf(0.7) * pct("amount", 1.0);
                buf[0] = [pr, env, (pr * 18.0).floor(), seed_of(&p)];
                buf[1] = [(p.f("block_size") * sc).max(2.0), 40.0 * sc, 0.0, 0.0];
                (Prog::TGlitch, 2, Samp::Linear)
            }
            ids::T_ZOOM_PUNCH => {
                let c = p.v2("center");
                let (to_b, s, blur) = punch_state(pr, p.s("direction") != "out", pct("blur", 2.0));
                let streak = blur.abs() * hd;
                let half = streak > 40.0;
                let res = if half { streak * 0.5 } else { streak };
                let taps = if res < 1.0 { 1.0 } else { (res / 3.0).ceil().clamp(2.0, 14.0) };
                let flash = pct("flash", 1.0) * (-((pr - 0.5) / 0.07).powi(2)).exp();
                buf[0] = [to_b as u32 as f32, s, blur, taps];
                buf[1] = [c[0], c[1], flash, 0.0];
                self.draw_maybe_half(ctx, half, Prog::TZoom, output, a, b, Samp::Mirror, &buf[..2]);
                return Ok(());
            }
            ids::T_SPIN => {
                let sign = if p.s("rotation") == "counterclockwise" { -1.0 } else { 1.0 };
                let turns = p.f("turns").clamp(0.0, 10.0) * std::f32::consts::TAU;
                let to_b = pr >= 0.5;
                let q = if to_b { 2.0 * pr - 1.0 } else { 2.0 * pr };
                let (ang, speed) = if to_b { (-0.5 * turns * (1.0 - q).powi(2), turns * (1.0 - q)) } else { (0.5 * turns * q * q, turns * q) };
                let span = speed * 0.05 * pct("blur", 2.0);
                let arc = span * hd;
                let half = arc > 48.0;
                let res = if half { arc * 0.5 } else { arc };
                let taps = if res < 1.0 { 1.0 } else { (res / 3.0).ceil().clamp(2.0, 16.0) };
                let c = p.v2("center");
                let zoom = 1.0 + 0.35 * (PI * pr).sin().powi(2);
                let cx = if half { [c[0] * w * 0.5, c[1] * h * 0.5] } else { [c[0] * w, c[1] * h] };
                buf[0] = [to_b as u32 as f32, sign * ang, sign * span, taps];
                buf[1] = [cx[0], cx[1], zoom, 0.0];
                self.draw_maybe_half(ctx, half, Prog::Spin, output, a, b, Samp::Mirror, &buf[..2]);
                return Ok(());
            }
            ids::T_LIGHT_LEAK => {
                let seed = seed_of(&p);
                buf[0] = [pr, pct("intensity", 2.0), pr * 2.5 + seed * 0.37 % 50.0, seed];
                buf[1] = linear(p.color("color_a"));
                buf[2] = linear(p.color("color_b"));
                buf[3] = [w / h.max(1.0), 1.0, 0.0, 0.0];
                let field = ctx.pool.get(ctx.gpu, output.width.div_ceil(4).max(1), output.height.div_ceil(4).max(1));
                kit.draw(ctx.encoder, Prog::TLeakField, &field, a, b, Samp::Linear, &buf[..4]);
                kit.draw3(ctx.encoder, Prog::TLeak, output, a, b, &field, Samp::Linear, &buf[..1]);
                ctx.pool.put(field);
                return Ok(());
            }
            ids::T_FLASH => {
                buf[0] = [pr, pct("peak", 1.0), 0.0, 0.0];
                buf[1] = linear(p.color("color"));
                (Prog::TFlash, 2, Samp::Linear)
            }
            ids::T_SHAPE_WIPE => {
                let shape = match p.s("shape") {
                    "diamond" => 1,
                    "star" => 2,
                    "heart" => 3,
                    _ => 0,
                };
                let c = p.v2("center");
                let cp = [c[0] * w, c[1] * h];
                let rot = p.f("rotation").to_radians();
                let soft = p.f("softness").max(0.0) * sc;
                let border = p.f("border").max(0.0) * sc;
                let end = cover_size(shape, cp, rot, w, h, soft * 0.5 + 1.0 + border);
                buf[0] = [cp[0], cp[1], ease_in_out(pr) * end, shape as f32];
                buf[1] = [soft, rot, border, 0.0];
                buf[2] = premul(p.color("border_color"));
                (Prog::Shape, 3, Samp::Linear)
            }
            ids::T_DOORS => {
                let e = if p.b("ease") { ease_in_out(pr) } else { pr };
                let out = 1.0 - (1.0 - pr).powi(3);
                buf[0] = [e, (p.s("orientation") == "horizontal") as u32 as f32, 1.0 + 0.12 * (1.0 - out), w / h.max(1.0)];
                (Prog::Doors, 1, Samp::Linear)
            }
            ids::T_INK => {
                let s = pct("softness", 1.0).max(0.002);
                let scale = (p.f("scale") * sc).max(4.0);
                buf[0] = [pr * (1.0 + s), s, scale, seed_of(&p)];
                buf[1] = [p.f("edge").max(0.0) * sc / scale * 0.35, w * 0.5, h * 0.5, 1.0 / hd.max(1.0)];
                buf[2] = premul(p.color("edge_color"));
                buf[3] = [(pr.min(1.0 - pr) * 8.0).min(1.0), 0.0, 0.0, 0.0];
                (Prog::Ink, 4, Samp::Linear)
            }
            ids::T_SLIDE_BOUNCE => {
                let m = motion(p.s("direction"));
                let bounce = pct("bounce", 1.0);
                let e = spring(pr, bounce);
                let dp = 1.0 / 60.0;
                let speed = (spring((pr + dp).min(1.0), bounce) - spring((pr - dp).max(0.0), bounce)).abs() / (2.0 * dp);
                let span = speed * 0.03 * pct("blur", 2.0);
                let span_px = span * if m[0] != 0.0 { w } else { h };
                let taps = if span_px < 1.5 { 1.0 } else { (span_px / 3.0).ceil().clamp(2.0, 16.0) };
                buf[0] = [m[0], m[1], e, span];
                buf[1] = [taps, 0.0, 0.0, 0.0];
                (Prog::Slide, 2, Samp::Linear)
            }
            ids::T_FLIP => {
                let m = motion(p.s("direction"));
                let vertical = m[1] != 0.0;
                // Faces move toward -x in the shader's frame; "right" and "down" mirror it.
                let mirror = m[0] > 0.0 || m[1] > 0.0;
                let asp = w / h.max(1.0);
                let (hx, hy) = if vertical { (1.0, asp) } else { (asp, 1.0) };
                let cube = p.s("style") != "flip";
                let e = ease_in_out(pr);
                let (theta, dz) = if cube { (e * PI * 0.5, 0.9 * hx * (PI * pr).sin().powi(2)) } else { (e * PI, 0.6 * hx.max(hy) * (PI * pr).sin().powi(2)) };
                buf[0] = [theta, (!cube) as u32 as f32, dz, mirror as u32 as f32];
                buf[1] = [hx, hy, 2.5 * hx.max(hy), vertical as u32 as f32];
                buf[2] = [h * 0.5, 0.0, 0.0, 0.0];
                (Prog::Flip, 3, Samp::Linear)
            }
            other => anyhow::bail!("razor-fx-extra has no transition {other}"),
        };
        kit.draw(ctx.encoder, prog, output, a, b, samp, &buf[..n]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn punch_lands_at_one_and_cuts_cleanly() {
        for zin in [true, false] {
            let (b0, s0, _) = punch_state(0.0, zin, 1.0);
            assert!(!b0 && (s0 - 1.0).abs() < 1e-6);
            let (b1, s1, bl1) = punch_state(1.0, zin, 1.0);
            assert!(b1 && (s1 - 1.0).abs() < 1e-6 && bl1.abs() < 1e-6);
        }
    }

    #[test]
    fn shapes_cover_the_frame_at_the_end() {
        let (w, h) = (540.0, 960.0);
        for shape in 0..4 {
            for c in [[0.5, 0.5], [0.1, 0.9]] {
                let cp = [c[0] * w, c[1] * h];
                let r = cover_size(shape, cp, 0.4, w, h, 2.0);
                assert!(r.is_finite() && r > 0.0);
                // Every pixel of the frame is inside, not just the border.
                let (s, co) = (0.4f32.sin(), 0.4f32.cos());
                for y in (0..960).step_by(37) {
                    for x in (0..540).step_by(29) {
                        let d = [x as f32 - cp[0], y as f32 - cp[1]];
                        let v = [co * d[0] + s * d[1], -s * d[0] + co * d[1]];
                        assert!(sdf(shape, v, r) < 0.0, "shape {shape} misses {x},{y}");
                    }
                }
            }
        }
    }
}
