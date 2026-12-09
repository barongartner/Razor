//! The video effects. One `VideoPass` handles every `razor.extra.*` id; each id is one draw
//! at full size, plus a small low-resolution blur chain for Tilt-Shift and Outline Glow.

use crate::ids;
use crate::kit::{linear, premul, straight, Kit, Prog, Samp};
use crate::motion::{decay_env, parse_times, shake, since_beat};
use crate::params::Params;
use razor_core::ResolvedEffect;
use razor_gpu::{Frame, PassCtx, VideoPass};
use std::sync::Arc;

pub struct ExtraFx {
    kit: Arc<Kit>,
}

impl ExtraFx {
    pub(crate) fn new(kit: Arc<Kit>) -> ExtraFx {
        ExtraFx { kit }
    }
}

pub(crate) const KINDS: &[&str] = &[
    ids::RGB_SPLIT,
    ids::GLITCH,
    ids::VHS,
    ids::CAMERA_SHAKE,
    ids::ZOOM_PUNCH,
    ids::LIGHT_LEAK,
    ids::LENS_FLARE,
    ids::LETTERBOX,
    ids::DUOTONE,
    ids::HALFTONE,
    ids::PIXEL_SORT,
    ids::SPEED_LINES,
    ids::TILT_SHIFT,
    ids::EDGE_GLOW,
    ids::FLASH,
    ids::STROBE,
];

pub(crate) fn scale_of(ctx: &PassCtx) -> f32 {
    if ctx.scale > 0.0 && ctx.scale.is_finite() { ctx.scale } else { 1.0 }
}

pub(crate) fn seed_of(p: &Params) -> f32 {
    p.f("seed").abs().round().min(1.0e6)
}

/// Pattern step that changes `rate` times a second (0 = frozen), as a float the shaders turn
/// back into an integer.
fn pattern_step(secs: f64, rate: f32) -> f32 {
    if rate <= 0.0 { 0.0 } else { (secs * rate as f64).floor().rem_euclid(1048576.0) as f32 }
}

/// Downsample `input` (gamma) to a small linear-light copy and Gaussian blur it with `sigma`
/// pixels (at the input's size). Returns the blurred frame; the caller puts it back in the pool.
pub(crate) fn blur_small(kit: &Kit, ctx: &mut PassCtx, input: &Frame, sigma: f32) -> Frame {
    let eighth = sigma / 4.0 > 6.0;
    let (w4, h4) = (input.width.div_ceil(4).max(1), input.height.div_ceil(4).max(1));
    let d4 = ctx.pool.get(ctx.gpu, w4, h4);
    kit.draw(ctx.encoder, Prog::Down4, &d4, input, input, Samp::Linear, &[[1.0, 0.0, 0.0, 0.0]]);
    let (src, f) = if eighth {
        let d8 = ctx.pool.get(ctx.gpu, w4.div_ceil(2).max(1), h4.div_ceil(2).max(1));
        kit.draw(ctx.encoder, Prog::Down2, &d8, &d4, &d4, Samp::Linear, &[]);
        ctx.pool.put(d4);
        (d8, 8.0)
    } else {
        (d4, 4.0)
    };
    
    gauss(kit, ctx, src, sigma / f)
}

/// Separable Gaussian of `src` (consumed) with `sigma` texels; at most 16 taps a side, wider
/// blurs space the taps out.
pub(crate) fn gauss(kit: &Kit, ctx: &mut PassCtx, src: Frame, sigma: f32) -> Frame {
    let sigma = sigma.max(0.3);
    let step = (sigma / 6.0).max(1.0);
    let s = sigma / step;
    let r = (s * 2.5).ceil().clamp(1.0, 16.0);
    let tmp = ctx.pool.get(ctx.gpu, src.width, src.height);
    kit.draw(ctx.encoder, Prog::Gauss, &tmp, &src, &src, Samp::Linear, &[[step, 0.0, s, r]]);
    kit.draw(ctx.encoder, Prog::Gauss, &src, &tmp, &tmp, Samp::Linear, &[[0.0, step, s, r]]);
    ctx.pool.put(tmp);
    src
}

impl VideoPass for ExtraFx {
    fn kinds(&self) -> &'static [&'static str] {
        KINDS
    }

    fn apply(&self, ctx: &mut PassCtx, effect: &ResolvedEffect, input: &Frame, output: &Frame) -> anyhow::Result<()> {
        let kit = &*self.kit;
        let p = Params::new(&effect.kind, &effect.params);
        let sc = scale_of(ctx);
        let (w, h) = (output.width as f32, output.height as f32);
        let secs = ctx.local.secs();
        let secs = if secs.is_finite() { secs } else { 0.0 };
        let frame = ctx.local.frame(ctx.rate).rem_euclid(1 << 20) as f32;
        let hd = 0.5 * (w * w + h * h).sqrt();
        let pct = |name: &str, max: f32| (p.f(name) / 100.0).clamp(0.0, max);
        // Normalized centers and positions are on the picture (a letterboxed clip keeps them off
        // the bars), in output pixels.
        let pic = ctx.picture();
        let on_pic = |c: [f32; 2]| [pic[0] + c[0] * pic[2], pic[1] + c[1] * pic[3]];
        let mut buf = [[0.0f32; 4]; 5];
        let (prog, n, samp) = match effect.kind.as_str() {
            ids::RGB_SPLIT => {
                let jit = pct("jitter", 1.0);
                let wob = if jit > 0.0 { 1.0 + jit * (crate::motion::noise1(frame as f64 * 0.7, seed_hash(&effect.kind), 0) as f32 * 1.4) } else { 1.0 };
                let amount = p.f("amount").max(0.0) * sc * wob.max(0.0);
                if amount < 0.05 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let a = p.f("angle").to_radians();
                let c = p.v2("center");
                let radial = p.s("mode") != "linear";
                buf[0] = [amount, if radial { 0.0 } else { 1.0 }, a.cos(), a.sin()];
                let cp = on_pic(c);
                buf[1] = [cp[0], cp[1], 1.0 / hd.max(1.0), 0.0];
                (Prog::RgbSplit, 2, Samp::Linear)
            }
            ids::GLITCH => {
                let amt = pct("amount", 1.0);
                if amt <= 0.0 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                buf[0] = [pattern_step(secs, p.f("speed")), amt, (p.f("block_size") * sc).max(2.0), p.f("tear").max(0.0) * sc];
                buf[1] = [seed_of(&p), 0.0, 0.0, 0.0];
                (Prog::Glitch, 2, Samp::Linear)
            }
            ids::VHS => {
                let amt = pct("amount", 1.0);
                if amt <= 0.0 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                buf[0] = [frame, amt, pct("tracking", 1.0), p.f("bleed").max(0.0) * sc];
                buf[1] = [pct("noise", 1.0), p.f("jitter").max(0.0) * sc, seed_of(&p), sc];
                buf[2] = [(secs % 100000.0) as f32, 0.0, 0.0, 0.0];
                (Prog::Vhs, 3, Samp::Linear)
            }
            ids::CAMERA_SHAKE => {
                let amp = p.f("intensity").max(0.0) * sc;
                let rot = p.f("rotation").clamp(0.0, 45.0).to_radians();
                let freq = p.f("frequency").max(0.0) as f64;
                let seed = seed_of(&p) as u32;
                let (dx, dy, dr) = shake(secs, freq, seed);
                let (ox, oy, th) = (dx as f32 * amp, dy as f32 * amp, dr as f32 * rot);
                // Zoom just enough that the worst-case offset and tilt never show an edge.
                let mirror = p.s("edges") == "mirror";
                let zoom = if mirror { 1.0 } else { rot.cos() + rot.sin() * w.max(h) / w.min(h).max(1.0) + 2.0 * amp / w.min(h).max(1.0) };
                // Motion blur: where this pixel's sample point was half a frame ago.
                let dt = 0.5 / ctx.rate.fps().max(1.0);
                let (px0, py0, _) = shake(secs - dt, freq, seed);
                let mb = pct("motion_blur", 1.0);
                let dq = [(ox - px0 as f32 * amp) * mb * 2.0, (oy - py0 as f32 * amp) * mb * 2.0];
                let len = (dq[0] * dq[0] + dq[1] * dq[1]).sqrt();
                let taps = if len < 1.0 { 1.0 } else { (len / 2.0).ceil().clamp(2.0, 12.0) };
                let k = input.width as f32 / w.max(1.0);
                let (c, s) = (th.cos(), th.sin());
                buf[0] = [c * k / zoom, s * k / zoom, -s * k / zoom, c * k / zoom];
                buf[1] = [w * 0.5, h * 0.5, input.width as f32 * 0.5 - ox * k, input.height as f32 * 0.5 - oy * k];
                buf[2] = [-dq[0] * k, -dq[1] * k, 0.0, taps];
                (Prog::Xform, 4, if mirror { Samp::Mirror } else { Samp::Linear })
            }
            ids::ZOOM_PUNCH => {
                let times = parse_times(p.s("beats"));
                let env = decay_env(since_beat(&times, p.f("bpm") as f64, secs), p.f("decay").max(0.0) as f64);
                let amt = pct("amount", 1.0);
                if env * amt <= 1e-4 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let s = 1.0 + amt * env;
                let c = p.v2("center");
                let k = input.width as f32 / w.max(1.0);
                let radial = (p.f("blur") / 100.0).clamp(0.0, 2.0) * 0.25 * amt * env;
                let taps = (radial * hd / 2.5).ceil().clamp(1.0, 12.0);
                let cp = on_pic(c);
                let ci = [cp[0] * k, cp[1] * k];
                buf[0] = [k / s, 0.0, 0.0, k / s];
                buf[1] = [cp[0], cp[1], ci[0], ci[1]];
                buf[2] = [0.0, 0.0, radial, taps];
                buf[3] = [ci[0], ci[1], 0.0, 0.0];
                (Prog::Xform, 4, Samp::Linear)
            }
            ids::LIGHT_LEAK => {
                let i = pct("intensity", 2.0);
                if i <= 0.0 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let t = (secs * pct("speed", 5.0) as f64 % 10000.0) as f32;
                buf[0] = [t, i, seed_of(&p), pct("size", 4.0).max(0.2)];
                buf[1] = linear(p.color("color_a"));
                buf[2] = linear(p.color("color_b"));
                buf[3] = [w / h.max(1.0), 0.0, 0.0, 0.0];
                let field = ctx.pool.get(ctx.gpu, output.width.div_ceil(4).max(1), output.height.div_ceil(4).max(1));
                kit.draw(ctx.encoder, Prog::LeakField, &field, input, input, Samp::Linear, &buf[..4]);
                kit.draw(ctx.encoder, Prog::Leak, output, input, &field, Samp::Linear, &[]);
                ctx.pool.put(field);
                return Ok(());
            }
            ids::LENS_FLARE => {
                let i = pct("intensity", 3.0);
                if i <= 0.0 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                // Position is normalized to the picture, not the canvas: a landscape clip on a
                // vertical sequence keeps its light on the picture instead of in the bars.
                let lp = p.v2("position");
                let [fx, fy, fw, fh] = ctx.picture();
                buf[0] = [fx + lp[0] * fw, fy + lp[1] * fh, i, pct("streak", 3.0) * 0.5 * fw.max(fh * 0.5) + 1.0];
                buf[1] = linear(p.color("color"));
                buf[2] = [fx + fw * 0.5, fy + fh * 0.5, p.b("ghosts") as u32 as f32, (p.f("size") * sc).max(1.0)];
                (Prog::Flare, 3, Samp::Linear)
            }
            ids::LETTERBOX => {
                let aspect = p.f("aspect").clamp(0.05, 20.0);
                let off = (p.f("offset") / 100.0).clamp(-1.0, 1.0);
                let frame_aspect = w / h.max(1.0);
                let rect = if aspect >= frame_aspect {
                    let vh = w / aspect;
                    let y0 = (h - vh) * 0.5 * (1.0 + off);
                    [-1.0e6, y0, 1.0e6, y0 + vh]
                } else {
                    let vw = h * aspect;
                    let x0 = (w - vw) * 0.5 * (1.0 + off);
                    [x0, -1.0e6, x0 + vw, 1.0e6]
                };
                buf[0] = rect;
                buf[1] = premul(p.color("color"));
                buf[2] = [p.f("softness").max(0.0) * sc, pct("opacity", 1.0), 0.0, 0.0];
                (Prog::Letterbox, 3, Samp::Linear)
            }
            ids::DUOTONE => {
                buf[0] = straight(p.color("shadow"));
                buf[1] = straight(p.color("highlight"));
                buf[2] = [pct("mix", 1.0), pct("contrast", 3.0), 0.0, 0.0];
                (Prog::Duotone, 3, Samp::Linear)
            }
            ids::HALFTONE => {
                buf[0] = [(p.f("size") * sc).max(2.0), p.f("angle").to_radians(), (p.s("mode") == "color") as u32 as f32, pct("mix", 1.0)];
                buf[1] = straight(p.color("ink"));
                buf[2] = straight(p.color("paper"));
                (Prog::Halftone, 3, Samp::Linear)
            }
            ids::PIXEL_SORT => {
                let len = (p.f("length") * sc).max(0.0);
                let (lo, hi) = (pct("low", 1.0), pct("high", 1.0));
                if len < 1.0 || lo >= hi {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let a = p.f("angle").to_radians();
                // 16 taps each way at most; never closer than 2 px at full resolution.
                let step = (len / 16.0).max(2.0 * sc).max(1.0);
                let taps = (len / step).ceil().clamp(1.0, 16.0);
                buf[0] = [a.cos(), a.sin(), step, taps];
                buf[1] = [lo, hi, p.b("reverse") as u32 as f32, 0.0];
                (Prog::PixelSort, 2, Samp::Linear)
            }
            ids::SPEED_LINES => {
                let op = pct("opacity", 1.0);
                if op <= 0.0 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let c = p.v2("center");
                let a = p.f("angle").to_radians();
                let linear_mode = p.s("mode") == "linear";
                let cp = on_pic(c);
                buf[0] = [cp[0], cp[1], linear_mode as u32 as f32, p.f("density").clamp(1.0, 400.0).round()];
                buf[1] = premul(p.color("color"));
                buf[2] = [pct("clear", 1.0) * hd, p.f("thickness").max(0.1) * sc, pattern_step(secs, p.f("speed")), op];
                buf[3] = [a.cos(), a.sin(), seed_of(&p), hd];
                (Prog::SpeedLines, 4, Samp::Linear)
            }
            ids::TILT_SHIFT => {
                let blur = p.f("blur").max(0.0) * sc;
                if blur < 0.5 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let c = p.v2("center");
                let a = p.f("angle").to_radians();
                // Two blur levels from the same small copy: half strength and full strength.
                let light = blur_small(kit, ctx, input, blur * 0.25);
                let heavy_src = ctx.pool.get(ctx.gpu, light.width, light.height);
                kit.copy(ctx.encoder, &light, &heavy_src);
                let f = input.width as f32 / light.width as f32;
                let heavy = gauss(kit, ctx, heavy_src, blur * 0.5 * 0.866 / f);
                let params = [
                    [on_pic(c)[0], on_pic(c)[1], -a.sin(), a.cos()],
                    [pct("focus", 1.0) * pic[3], pct("falloff", 1.0) * pic[3], (p.s("shape") == "radial") as u32 as f32, pct("saturation", 2.0)],
                ];
                kit.draw3(ctx.encoder, Prog::TiltShift, output, input, &light, &heavy, Samp::Linear, &params);
                ctx.pool.put(light);
                ctx.pool.put(heavy);
                return Ok(());
            }
            ids::EDGE_GLOW => {
                let width = p.f("width").max(0.0) * sc;
                let glow = p.f("glow").max(0.0) * sc;
                let gi = pct("glow_intensity", 4.0);
                let glow_on = glow >= 0.5 && gi > 0.0;
                let params = [[width, gi, glow_on as u32 as f32, 0.0], premul(p.color("color")), linear(p.color("glow_color"))];
                // The small blurred copy is the glow, and also tells the full-size pass where the
                // subject's edge is so it only dilates there.
                let sigma = if glow_on { glow * 0.5 } else { width.max(2.0 * sc) };
                let blurred = blur_small(kit, ctx, input, sigma.max(width * 0.5));
                kit.draw(ctx.encoder, Prog::EdgeGlow, output, input, &blurred, Samp::Linear, &params);
                ctx.pool.put(blurred);
                return Ok(());
            }
            ids::FLASH => {
                let times = parse_times(p.s("times"));
                let env = decay_env(since_beat(&times, 0.0, secs), p.f("decay").max(0.0) as f64).sqrt() * pct("intensity", 1.0);
                if env <= 1e-4 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let c = linear(p.color("color"));
                buf[0] = [c[0], c[1], c[2], env];
                (Prog::Flash, 1, Samp::Linear)
            }
            ids::STROBE => {
                let rate = p.f("rate").max(0.0) as f64;
                let fps = ctx.rate.fps().max(1.0);
                let f = ctx.local.frame(ctx.rate) as f64;
                let phase = (f * rate / fps).rem_euclid(1.0);
                let on = rate > 0.0 && phase < (p.f("duty") / 100.0).clamp(0.0, 1.0) as f64;
                let i = pct("intensity", 1.0);
                if !on || i <= 0.0 {
                    kit.copy(ctx.encoder, input, output);
                    return Ok(());
                }
                let mode = match p.s("mode") {
                    "black" => 1.0,
                    "color" => 2.0,
                    "invert" => 3.0,
                    "exposure" => 4.0,
                    _ => 0.0,
                };
                buf[0] = [mode, i, 0.0, 0.0];
                buf[1] = premul(p.color("color"));
                (Prog::Strobe, 2, Samp::Linear)
            }
            other => anyhow::bail!("razor-fx-extra has no effect {other}"),
        };
        kit.draw(ctx.encoder, prog, output, input, input, samp, &buf[..n]);
        Ok(())
    }
}

/// A fixed per-kind seed for jitter that has no seed param.
fn seed_hash(kind: &str) -> u32 {
    kind.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619))
}
