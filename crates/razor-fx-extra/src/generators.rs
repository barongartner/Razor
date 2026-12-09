//! Generators: animated gradient, film grain overlay, bokeh, grid backgrounds.

use crate::effects::{scale_of, seed_of};
use crate::ids;
use crate::kit::{linear, oklab, straight, Kit, Prog, Samp};
use crate::params::Params;
use razor_core::ResolvedEffect;
use razor_gpu::{Frame, GeneratorPass, PassCtx};
use std::sync::Arc;

pub struct ExtraGenerators {
    kit: Arc<Kit>,
}

impl ExtraGenerators {
    pub(crate) fn new(kit: Arc<Kit>) -> ExtraGenerators {
        ExtraGenerators { kit }
    }
}

pub(crate) const KINDS: &[&str] = &[ids::G_GRADIENT, ids::G_GRAIN, ids::G_BOKEH, ids::G_GRID];

impl GeneratorPass for ExtraGenerators {
    fn kinds(&self) -> &'static [&'static str] {
        KINDS
    }

    fn apply(&self, ctx: &mut PassCtx, effect: &ResolvedEffect, output: &Frame) -> anyhow::Result<()> {
        let kit = &*self.kit;
        let p = Params::new(&effect.kind, &effect.params);
        let sc = scale_of(ctx);
        let (w, h) = (output.width as f32, output.height as f32);
        let secs = ctx.local.secs();
        let secs = if secs.is_finite() { secs } else { 0.0 };
        let frame = ctx.local.frame(ctx.rate).rem_euclid(1 << 20) as f32;
        let pct = |name: &str, lo: f32, hi: f32| (p.f(name) / 100.0).clamp(lo, hi);
        let mut buf = [[0.0f32; 4]; 6];
        let (prog, n) = match effect.kind.as_str() {
            ids::G_GRADIENT => {
                let t = (secs * pct("speed", 0.0, 5.0) as f64 % 100000.0) as f32;
                buf[0] = oklab(p.color("color_a"));
                buf[1] = oklab(p.color("color_b"));
                buf[2] = oklab(p.color("color_c"));
                buf[3] = oklab(p.color("color_d"));
                buf[4] = [t, w / h.max(1.0), seed_of(&p), pct("softness", 0.2, 3.0)];
                (Prog::Mesh, 5)
            }
            ids::G_GRAIN => {
                buf[0] = [frame, pct("amount", 0.0, 1.0), p.f("size").max(0.1) * sc, (p.s("background") == "transparent") as u32 as f32];
                buf[1] = [pct("dust", 0.0, 1.0), pct("flicker", 0.0, 1.0), seed_of(&p), sc];
                (Prog::Grain, 2)
            }
            ids::G_BOKEH => {
                buf[0] = [(secs % 100000.0) as f32, (p.f("size") * sc).max(2.0), pct("density", 0.0, 1.0), seed_of(&p)];
                buf[1] = linear(p.color("color_a"));
                buf[2] = linear(p.color("color_b"));
                buf[3] = straight(p.color("background"));
                buf[4] = [p.b("transparent") as u32 as f32, sc, pct("speed", 0.0, 5.0), 0.0];
                (Prog::Bokeh, 5)
            }
            ids::G_GRID => {
                let style = match p.s("style") {
                    "lines" => 1.0,
                    "dots" => 2.0,
                    "perspective" => 3.0,
                    _ => 0.0,
                };
                let spacing = (p.f("spacing") * sc).max(2.0);
                // Scroll by one cell every two seconds at 100 percent; wrap to keep precision.
                let scroll = ((secs * 0.5 * pct("speed", -5.0, 5.0) as f64).rem_euclid(1000.0) as f32) * spacing;
                buf[0] = [spacing, p.f("thickness").max(0.1) * sc, style, pct("glow", 0.0, 2.0)];
                buf[1] = linear(p.color("line_color"));
                buf[2] = linear(p.color("background"));
                buf[3] = [scroll, p.f("angle").to_radians(), sc, 0.0];
                (Prog::Grid, 4)
            }
            other => anyhow::bail!("razor-fx-extra has no generator {other}"),
        };
        kit.draw(ctx.encoder, prog, output, &kit.empty, &kit.empty, Samp::Linear, &buf[..n]);
        Ok(())
    }
}
