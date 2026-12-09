//! Generators: Color Matte, Linear and Radial Gradient, Bars, Noise, Checkerboard, Countdown.

use crate::blur::scale_of;
use crate::ids;
use crate::kit::{premul, straight, Kit, Prog, Samp};
use crate::params::Params;
use razor_core::ResolvedEffect;
use razor_gpu::{Frame, GeneratorPass, PassCtx};
use std::sync::Arc;

/// Number shown and sweep position of the countdown leader at `t` seconds, or None once it has
/// run out (black).
pub(crate) fn countdown_state(start: i64, t: f64) -> Option<(i64, f32)> {
    let t = t.max(0.0);
    let n = start - t.floor() as i64;
    (n >= 1).then(|| (n, t.fract() as f32))
}

pub struct GeneratorFx {
    kit: Arc<Kit>,
}

impl GeneratorFx {
    pub(crate) fn new(kit: Arc<Kit>) -> GeneratorFx {
        GeneratorFx { kit }
    }
}

pub(crate) const KINDS: &[&str] = &[
    ids::SOLID,
    ids::LINEAR_GRADIENT,
    ids::RADIAL_GRADIENT,
    ids::BARS,
    ids::NOISE,
    ids::CHECKERBOARD,
    ids::COUNTDOWN,
];

impl GeneratorPass for GeneratorFx {
    fn kinds(&self) -> &'static [&'static str] {
        KINDS
    }

    fn apply(&self, ctx: &mut PassCtx, effect: &ResolvedEffect, output: &Frame) -> anyhow::Result<()> {
        let kit = &*self.kit;
        let p = Params::new(&effect.kind, &effect.params);
        let sc = scale_of(ctx);
        let (w, h) = (output.width as f32, output.height as f32);
        let mut buf = [[0.0f32; 4]; 5];
        let (prog, n) = match effect.kind.as_str() {
            ids::SOLID => {
                buf[0] = premul(p.color("color"));
                (Prog::Solid, 1)
            }
            ids::LINEAR_GRADIENT => {
                let s = p.v2("start");
                let e = p.v2("end");
                buf[0] = [s[0] * w, s[1] * h, e[0] * w, e[1] * h];
                buf[1] = straight(p.color("start_color"));
                buf[2] = straight(p.color("end_color"));
                buf[3] = [p.b("dither") as u32 as f32, p.b("linear_blend") as u32 as f32, 0.0, 0.0];
                (Prog::LinGrad, 4)
            }
            ids::RADIAL_GRADIENT => {
                let c = p.v2("center");
                let r = p.f("radius").max(0.0) / 100.0 * 0.5 * (w * w + h * h).sqrt();
                buf[0] = [c[0] * w, c[1] * h, r, 0.0];
                buf[1] = straight(p.color("inner_color"));
                buf[2] = straight(p.color("outer_color"));
                buf[3] = [p.b("dither") as u32 as f32, p.b("linear_blend") as u32 as f32, 0.0, 0.0];
                (Prog::RadGrad, 4)
            }
            ids::BARS => {
                buf[0] = [(p.s("pattern") == "full") as u32 as f32, 0.0, 0.0, 0.0];
                (Prog::Bars, 1)
            }
            ids::NOISE => {
                let frame = if p.b("animate") { ctx.local.frame(ctx.rate).rem_euclid(1 << 20) as f32 } else { 0.0 };
                buf[0] = [
                    (p.f("scale") * sc).max(0.0),
                    p.f("detail").round().clamp(1.0, 6.0),
                    p.b("color") as u32 as f32,
                    p.f("contrast").max(0.0) / 100.0,
                ];
                buf[1] = [p.f("seed").abs().round().min(1.0e6), frame, p.f("brightness") / 100.0, 0.0];
                (Prog::Noise, 2)
            }
            ids::CHECKERBOARD => {
                let c = p.v2("center");
                buf[0] = [(p.f("size") * sc).max(1.0), c[0] * w, c[1] * h, 0.0];
                buf[1] = premul(p.color("color_a"));
                buf[2] = premul(p.color("color_b"));
                (Prog::Checker, 3)
            }
            ids::COUNTDOWN => {
                let start = p.f("start").round().clamp(1.0, 99.0) as i64;
                match countdown_state(start, ctx.local.secs()) {
                    Some((num, sweep)) => buf[0] = [num as f32, sweep, 1.0, 0.0],
                    None => buf[0] = [0.0, 0.0, 0.0, 0.0],
                }
                buf[1] = premul(p.color("background"));
                buf[2] = premul(p.color("sweep_color"));
                buf[3] = premul(p.color("line_color"));
                buf[4] = premul(p.color("number_color"));
                (Prog::Countdown, 5)
            }
            other => anyhow::bail!("razor-fx has no generator {other}"),
        };
        kit.draw(ctx.encoder, prog, output, &kit.empty, &kit.empty, Samp::Linear, &buf[..n]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_counts_down_then_goes_black() {
        assert_eq!(countdown_state(8, 0.0), Some((8, 0.0)));
        assert_eq!(countdown_state(8, 1.25).map(|s| s.0), Some(7));
        assert!((countdown_state(8, 1.25).unwrap().1 - 0.25).abs() < 1e-6);
        assert_eq!(countdown_state(8, 7.9).map(|s| s.0), Some(1));
        assert_eq!(countdown_state(8, 8.0), None);
    }
}
