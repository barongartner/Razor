//! Film Grain, Mosaic, Posterize, Invert.

use crate::blur::scale_of;
use crate::ids;
use crate::kit::{Kit, Prog, Samp};
use crate::params::Params;
use razor_core::ResolvedEffect;
use razor_gpu::{Frame, PassCtx, VideoPass};
use std::sync::Arc;

pub struct StylizeFx {
    kit: Arc<Kit>,
}

impl StylizeFx {
    pub(crate) fn new(kit: Arc<Kit>) -> StylizeFx {
        StylizeFx { kit }
    }
}

pub(crate) const KINDS: &[&str] = &[ids::FILM_GRAIN, ids::MOSAIC, ids::POSTERIZE, ids::INVERT];

impl VideoPass for StylizeFx {
    fn kinds(&self) -> &'static [&'static str] {
        KINDS
    }

    fn apply(&self, ctx: &mut PassCtx, effect: &ResolvedEffect, input: &Frame, output: &Frame) -> anyhow::Result<()> {
        let kit = &*self.kit;
        let p = Params::new(&effect.kind, &effect.params);
        let sc = scale_of(ctx);
        let (w, h) = (output.width as f32, output.height as f32);
        let (prog, params): (Prog, [[f32; 4]; 2]) = match effect.kind.as_str() {
            ids::FILM_GRAIN => {
                let amount = p.f("amount").clamp(0.0, 100.0) / 100.0;
                if amount <= 0.0 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let frame = if p.b("animate") { ctx.local.frame(ctx.rate).rem_euclid(1 << 20) as f32 } else { 0.0 };
                let seed = p.f("seed").abs().round().min(1.0e6);
                let size = p.f("size").max(0.1) * sc;
                (Prog::Grain, [[amount, size, p.f("color").clamp(0.0, 100.0) / 100.0, seed], [frame, 0.0, 0.0, 0.0]])
            }
            ids::MOSAIC => {
                let cell = (p.f("size") * sc).max(1.0);
                if cell <= 1.0 {
                    // One-pixel cells are the picture itself.
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                (Prog::Mosaic, [[cell, cell, w * 0.5, h * 0.5], [p.b("sharp_colors") as u32 as f32, 0.0, 0.0, 0.0]])
            }
            ids::POSTERIZE => (Prog::Posterize, [[p.f("levels").round().clamp(2.0, 255.0), 0.0, 0.0, 0.0], [0.0; 4]]),
            ids::INVERT if p.f("mix") <= 0.0 => {
                kit.copy(ctx.encoder, input, output);
                return Ok(());
            }
            ids::INVERT => {
                let mask = match p.s("channel") {
                    "red" => [1.0, 0.0, 0.0, 0.0],
                    "green" => [0.0, 1.0, 0.0, 0.0],
                    "blue" => [0.0, 0.0, 1.0, 0.0],
                    "alpha" => [0.0, 0.0, 0.0, 1.0],
                    _ => [1.0, 1.0, 1.0, 0.0],
                };
                let luma = (p.s("channel") == "luma") as u32 as f32;
                (Prog::Invert, [mask, [(p.f("mix") / 100.0).clamp(0.0, 1.0), luma, 0.0, 0.0]])
            }
            other => anyhow::bail!("razor-fx stylize pass got {other}"),
        };
        kit.draw(ctx.encoder, prog, output, input, input, Samp::Linear, &params);
        Ok(())
    }
}
