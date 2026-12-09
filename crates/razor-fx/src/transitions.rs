//! Video transitions. A missing side (`from` or `to` = None) is a transparent frame, so a
//! transition on a clip's head or tail fades from or to whatever is below.

use crate::ids;
use crate::kit::{Kit, Prog, Samp};
use crate::params::Params;
use razor_core::Value;
use razor_gpu::{Frame, PassCtx, TransitionPass};
use std::collections::BTreeMap;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;

pub(crate) fn ease_in_out(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    if p < 0.5 { 4.0 * p * p * p } else { 1.0 - (-2.0 * p + 2.0).powi(3) / 2.0 }
}

/// Derivative of `ease_in_out`.
pub(crate) fn ease_in_out_speed(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    if p < 0.5 { 12.0 * p * p } else { 3.0 * (-2.0 * p + 2.0).powi(2) }
}

/// Motion direction in uv for a direction choice ("left" = the picture moves left, so the new
/// clip comes in from the right).
pub(crate) fn motion(dir: &str) -> [f32; 2] {
    match dir {
        "right" => [1.0, 0.0],
        "up" => [0.0, -1.0],
        "down" => [0.0, 1.0],
        _ => [-1.0, 0.0],
    }
}

/// Zoom transition: which side shows, its scale and the signed blur fraction at progress `p`.
/// "in" pushes into the outgoing clip and lands on the incoming one; "out" pulls back.
pub(crate) fn zoom_state(p: f32, zoom_in: bool, max_zoom: f32, blur: f32) -> (bool, f32, f32) {
    let lz = max_zoom.max(1.01).ln();
    let to_side = p >= 0.5;
    let q = if to_side { 2.0 * p - 1.0 } else { 2.0 * p };
    let (log_s, speed) = if to_side { (-lz * (1.0 - q) * (1.0 - q), 2.0 * lz * (1.0 - q)) } else { (lz * q * q, 2.0 * lz * q) };
    let sign = if zoom_in { 1.0 } else { -1.0 };
    (to_side, (sign * log_s).exp(), sign * blur * 0.15 * speed)
}

pub struct TransitionFx {
    kit: Arc<Kit>,
}

impl TransitionFx {
    pub(crate) fn new(kit: Arc<Kit>) -> TransitionFx {
        TransitionFx { kit }
    }
}

pub(crate) const KINDS: &[&str] = &[
    ids::CROSS_DISSOLVE,
    ids::DIP_TO_BLACK,
    ids::DIP_TO_WHITE,
    ids::ADDITIVE_DISSOLVE,
    ids::FILM_DISSOLVE,
    ids::WIPE,
    ids::CLOCK_WIPE,
    ids::IRIS_ROUND,
    ids::IRIS_BOX,
    ids::PUSH,
    ids::SLIDE,
    ids::ZOOM,
    ids::WHIP,
    ids::LUMA_FADE,
];

impl TransitionPass for TransitionFx {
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
        let p = Params::new(kind, params);
        let a = from.unwrap_or(&kit.empty);
        let b = to.unwrap_or(&kit.empty);
        let pr = if progress.is_finite() { progress.clamp(0.0, 1.0) } else { 0.0 };
        let (w, h) = (output.width as f32, output.height as f32);
        let head = [pr, 0.0, 0.0, 0.0];
        let mut samp = Samp::Linear;
        let mut buf = [[0.0f32; 4]; 3];
        buf[0] = head;
        let (prog, n) = match kind {
            ids::CROSS_DISSOLVE => (Prog::Cross, 1),
            ids::DIP_TO_BLACK => {
                buf[1] = [0.0, 0.0, 0.0, 1.0];
                (Prog::Dip, 2)
            }
            ids::DIP_TO_WHITE => {
                buf[1] = [1.0, 1.0, 1.0, 1.0];
                (Prog::Dip, 2)
            }
            ids::ADDITIVE_DISSOLVE => (Prog::Additive, 1),
            ids::FILM_DISSOLVE => (Prog::Film, 1),
            ids::WIPE => {
                let ang = p.f("angle").to_radians();
                let d = [ang.cos(), ang.sin()];
                let smax = 0.5 * (d[0].abs() * w + d[1].abs() * h);
                let soft = p.f("softness").clamp(0.0, 100.0) / 100.0 * w.max(h);
                buf[1] = [d[0], d[1], smax, soft];
                (Prog::Wipe, 2)
            }
            ids::CLOCK_WIPE => {
                let c = p.v2("center");
                let soft = p.f("softness").clamp(0.0, 100.0) / 100.0 * FRAC_PI_2;
                buf[1] = [c[0] * w, c[1] * h, soft, p.f("start_angle").to_radians().rem_euclid(TAU)];
                buf[2] = [p.b("counterclockwise") as u32 as f32, 0.0, 0.0, 0.0];
                (Prog::Clock, 3)
            }
            ids::IRIS_ROUND | ids::IRIS_BOX => {
                let boxy = kind == ids::IRIS_BOX;
                let c = p.v2("center");
                let cp = [c[0] * w, c[1] * h];
                let aspect = w / h.max(1.0);
                let rmax = [[0.0, 0.0], [w, 0.0], [0.0, h], [w, h]]
                    .iter()
                    .map(|q: &[f32; 2]| {
                        let d = [(q[0] - cp[0]).abs(), (q[1] - cp[1]).abs()];
                        if boxy { d[0].max(d[1] * aspect) } else { (d[0] * d[0] + d[1] * d[1]).sqrt() }
                    })
                    .fold(0.0f32, f32::max);
                let soft = p.f("softness").clamp(0.0, 100.0) / 100.0 * 0.5 * w.max(h);
                buf[1] = [cp[0], cp[1], soft, rmax];
                buf[2] = [boxy as u32 as f32, aspect, 0.0, 0.0];
                (Prog::Iris, 3)
            }
            ids::PUSH | ids::SLIDE => {
                let m = motion(p.s("direction"));
                let e = if p.b("ease") { ease_in_out(pr) } else { pr };
                buf[1] = [m[0], m[1], e, (kind == ids::SLIDE) as u32 as f32];
                (Prog::Push, 2)
            }
            ids::WHIP => {
                let m = motion(p.s("direction"));
                let span = p.f("blur").clamp(0.0, 200.0) / 100.0 * 0.1 * ease_in_out_speed(pr);
                buf[1] = [m[0], m[1], ease_in_out(pr), span];
                let span_px = span * if m[0] != 0.0 { w } else { h };
                if span_px < 1.0 {
                    buf[2] = [1.0, 0.0, 0.0, 0.0];
                    (Prog::Whip, 3)
                } else {
                    // n taps across the span, then n taps across one gap: n * n samples. Long
                    // streaks hide resolution, so those frames blur at half size.
                    let half = span_px > 24.0;
                    let (tw, th) = if half { (output.width.div_ceil(2), output.height.div_ceil(2)) } else { (output.width, output.height) };
                    let n = (if half { span_px * 0.5 } else { span_px }).sqrt().ceil().clamp(2.0, 16.0);
                    buf[2] = [n, 1.0, 0.0, 0.0];
                    let tmp = ctx.pool.get(ctx.gpu, tw, th);
                    kit.draw(ctx.encoder, Prog::Whip, &tmp, a, b, Samp::Linear, &buf[..3]);
                    let st = [m[0] * span / (n * n), m[1] * span / (n * n)];
                    let line = [[st[0], st[1], n, -(n - 1.0) * 0.5], [0.0, (!half) as u32 as f32, 0.0, 0.0]];
                    if half {
                        let t2 = ctx.pool.get(ctx.gpu, tw, th);
                        kit.draw(ctx.encoder, Prog::Line, &t2, &tmp, &tmp, Samp::Linear, &line);
                        kit.draw(ctx.encoder, Prog::Up, output, &t2, &t2, Samp::Linear, &[]);
                        ctx.pool.put(t2);
                    } else {
                        kit.draw(ctx.encoder, Prog::Line, output, &tmp, &tmp, Samp::Linear, &line);
                    }
                    ctx.pool.put(tmp);
                    return Ok(());
                }
            }
            ids::ZOOM => {
                let c = p.v2("center");
                let (to_side, s, blur) = zoom_state(pr, p.s("direction") != "out", 3.0, p.f("blur").clamp(0.0, 200.0) / 100.0);
                buf[1] = [c[0], c[1], s, blur];
                samp = Samp::Mirror;
                // Longest streak in pixels decides the tap count.
                let streak = blur.abs() * 0.5 * (w * w + h * h).sqrt();
                if streak < 1.0 {
                    buf[2] = [to_side as u32 as f32, 1.0, 0.0, 0.0];
                    (Prog::ZoomT, 3)
                } else {
                    // Scale first (one tap, linear light), then blur along the rays in two
                    // coherent passes of n taps. Blurring while minifying would read texels far
                    // apart for neighbouring pixels and thrash the texture cache.
                    // Long streaks hide resolution, so those frames blur at half size.
                    let half = streak > 24.0;
                    let (tw, th) = if half { (output.width.div_ceil(2), output.height.div_ceil(2)) } else { (output.width, output.height) };
                    let n = (if half { streak * 0.5 } else { streak }).sqrt().ceil().clamp(2.0, 16.0);
                    buf[2] = [to_side as u32 as f32, 1.0, 1.0, 0.0];
                    buf[1][3] = 0.0;
                    let t1 = ctx.pool.get(ctx.gpu, tw, th);
                    let t2 = ctx.pool.get(ctx.gpu, tw, th);
                    kit.draw(ctx.encoder, Prog::ZoomT, &t1, a, b, samp, &buf[..3]);
                    let cp = [c[0] * tw as f32, c[1] * th as f32];
                    kit.draw(ctx.encoder, Prog::Radial, &t2, &t1, &t1, Samp::Linear, &[[cp[0], cp[1], 0.0, n], [blur, 0.0, 0.0, 0.0]]);
                    if half {
                        let t3 = ctx.pool.get(ctx.gpu, tw, th);
                        kit.draw(ctx.encoder, Prog::Radial, &t3, &t2, &t2, Samp::Linear, &[[cp[0], cp[1], 0.0, n], [blur / n, 0.0, 0.0, 0.0]]);
                        kit.draw(ctx.encoder, Prog::Up, output, &t3, &t3, Samp::Linear, &[]);
                        ctx.pool.put(t3);
                    } else {
                        kit.draw(ctx.encoder, Prog::Radial, output, &t2, &t2, Samp::Linear, &[[cp[0], cp[1], 0.0, n], [blur / n, 0.0, 1.0, 0.0]]);
                    }
                    ctx.pool.put(t1);
                    ctx.pool.put(t2);
                    return Ok(());
                }
            }
            ids::LUMA_FADE => {
                buf[1] = [p.f("softness").clamp(0.0, 100.0) / 100.0, p.b("invert") as u32 as f32, 0.0, 0.0];
                (Prog::LumaFade, 2)
            }
            other => anyhow::bail!("razor-fx has no transition {other}"),
        };
        kit.draw(ctx.encoder, prog, output, a, b, samp, &buf[..n]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_hits_the_ends() {
        assert_eq!(ease_in_out(0.0), 0.0);
        assert_eq!(ease_in_out(1.0), 1.0);
        assert!((ease_in_out(0.5) - 0.5).abs() < 1e-6);
        assert!((ease_in_out_speed(0.5) - 3.0).abs() < 1e-5);
    }

    #[test]
    fn zoom_is_continuous_and_lands_at_one() {
        let (to0, s0, _) = zoom_state(0.0, true, 3.0, 1.0);
        assert!(!to0 && (s0 - 1.0).abs() < 1e-6);
        let (to1, s1, b1) = zoom_state(1.0, true, 3.0, 1.0);
        assert!(to1 && (s1 - 1.0).abs() < 1e-6 && b1.abs() < 1e-6);
        // Just before the cut the outgoing clip is 3x, just after the incoming one is 1/3x:
        // the zoom keeps going the same way through the cut.
        let (_, a, ba) = zoom_state(0.4999, true, 3.0, 1.0);
        let (_, b, bb) = zoom_state(0.5, true, 3.0, 1.0);
        assert!((a - 3.0).abs() < 0.01 && (b - 1.0 / 3.0).abs() < 0.01, "{a} {b}");
        assert!((ba - bb).abs() < 0.01, "blur jumps at the cut: {ba} {bb}");
        let (_, o, _) = zoom_state(0.4999, false, 3.0, 1.0);
        assert!((o - 1.0 / 3.0).abs() < 0.01);
    }
}
