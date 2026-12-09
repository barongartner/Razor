//! Chroma Key and Luma Key.

use crate::blur::scale_of;
use crate::ids;
use crate::kit::{Kit, Prog, Samp};
use crate::params::Params;
use razor_core::{ResolvedEffect, Rgba};
use razor_gpu::{Frame, PassCtx, VideoPass};
use std::sync::Arc;

const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

fn cbcr(c: Rgba) -> [f32; 2] {
    let y = c.r * LUMA[0] + c.g * LUMA[1] + c.b * LUMA[2];
    [(c.b - y) / 1.8556, (c.r - y) / 1.5748]
}

/// Brightness-relative chroma of the key color (matches `kchroma` in key.wgsl).
pub(crate) fn key_chroma(c: Rgba) -> [f32; 2] {
    let y = c.r * LUMA[0] + c.g * LUMA[1] + c.b * LUMA[2];
    let [cb, cr] = cbcr(c);
    [cb / (y + 0.05), cr / (y + 0.05)]
}

pub struct KeyFx {
    kit: Arc<Kit>,
}

impl KeyFx {
    pub(crate) fn new(kit: Arc<Kit>) -> KeyFx {
        KeyFx { kit }
    }
}

pub(crate) const KINDS: &[&str] = &[ids::CHROMA_KEY, ids::LUMA_KEY];

impl VideoPass for KeyFx {
    fn kinds(&self) -> &'static [&'static str] {
        KINDS
    }

    fn apply(&self, ctx: &mut PassCtx, effect: &ResolvedEffect, input: &Frame, output: &Frame) -> anyhow::Result<()> {
        let kit = &*self.kit;
        let p = Params::new(&effect.kind, &effect.params);
        let sc = scale_of(ctx);
        match effect.kind.as_str() {
            ids::CHROMA_KEY => {
                let key = p.color("key_color");
                let k = key_chroma(key);
                let dir = {
                    let c = cbcr(key);
                    let l = (c[0] * c[0] + c[1] * c[1]).sqrt().max(1e-6);
                    [c[0] / l, c[1] / l]
                };
                let tol = p.f("tolerance").clamp(0.0, 100.0) / 100.0;
                let soft = p.f("softness").clamp(0.0, 100.0) / 100.0;
                let spill = p.f("spill").clamp(0.0, 100.0) / 100.0;
                let view = p.b("view_matte") as u32 as f32;
                let choke = p.f("choke") * sc;
                let r = choke.abs().round().min(64.0);
                let base = [[k[0], k[1], tol, soft], [spill, view, 0.0, 0.0], [dir[0], dir[1], 0.0, 0.0]];
                if r < 1.0 {
                    kit.draw(ctx.encoder, Prog::ChromaKey, output, input, input, Samp::Linear, &base);
                    return Ok(());
                }
                // Matte with straight color, then erode / grow it on each axis.
                let straight = [base[0], [spill, 0.0, 1.0, 0.0], base[2]];
                let m1 = ctx.pool.get(ctx.gpu, input.width, input.height);
                let m2 = ctx.pool.get(ctx.gpu, input.width, input.height);
                kit.draw(ctx.encoder, Prog::ChromaKey, &m1, input, input, Samp::Linear, &straight);
                let erode = (choke > 0.0) as u32 as f32;
                kit.draw(ctx.encoder, Prog::Choke, &m2, &m1, &m1, Samp::Linear, &[[1.0, 0.0, r, erode], [0.0, 0.0, 0.0, 0.0]]);
                kit.draw(ctx.encoder, Prog::Choke, output, &m2, &m2, Samp::Linear, &[[0.0, 1.0, r, erode], [1.0, view, 0.0, 0.0]]);
                ctx.pool.put(m1);
                ctx.pool.put(m2);
            }
            ids::LUMA_KEY => {
                let params = [[
                    p.f("threshold").clamp(0.0, 100.0) / 100.0,
                    p.f("softness").clamp(0.0, 100.0) / 100.0,
                    p.b("invert") as u32 as f32,
                    p.b("view_matte") as u32 as f32,
                ]];
                kit.draw(ctx.encoder, Prog::LumaKey, output, input, input, Samp::Linear, &params);
            }
            other => anyhow::bail!("razor-fx key pass got {other}"),
        }
        Ok(())
    }
}
