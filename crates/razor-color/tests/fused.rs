//! Fused grade against the stand-alone passes run one by one, on a synthetic frame with ramps,
//! hue sweeps, HDR values above 1, negatives, partial alpha and noise, from mild to extreme
//! settings. On display values the error must stay under 1/255 wherever the one-by-one chain is
//! stable under its own half-float rounding, and everywhere within 1/255 plus that rounding noise
//! (measured by nudging each intermediate frame one half-float step per channel). Also run planning, the
//! background-compile fallback, and pass counts and timings at 1080p. Skips (passes) when no
//! GPU opens. RAZOR_GPU=vulkan picks lavapipe on Linux CI.
//!
//! Comparison images land in CARGO_TARGET_TMPDIR/fused (per-pass | fused | diff x 64): look at them.

use razor_color::util::{read_frame, upload};
use razor_color::*;
use razor_core::{Curve, EffectId, Rate, ResolvedEffect, Value, registry};
use razor_gpu::{Frame, Gpu, PassCtx, TexturePool, VideoPass, wgpu};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Instant;

fn gpu() -> Option<&'static Gpu> {
    static G: OnceLock<Option<Gpu>> = OnceLock::new();
    let prefer = std::env::var("RAZOR_GPU").ok();
    G.get_or_init(|| match razor_gpu::open(prefer.as_deref()) {
        Ok(g) => {
            eprintln!("GPU: {} ({:?})", g.adapter_info.name, g.adapter_info.backend);
            Some(g)
        }
        Err(e) => {
            eprintln!("no GPU, skipping: {e}");
            None
        }
    })
    .as_ref()
}

fn kit() -> &'static (Vec<Box<dyn VideoPass>>, FusedGrade) {
    static K: OnceLock<(Vec<Box<dyn VideoPass>>, FusedGrade)> = OnceLock::new();
    K.get_or_init(|| {
        let k = passes_and_fused(gpu().unwrap());
        k.1.set_background_compile(false);
        k
    })
}

fn out_dir() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("fused");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn effect(kind: &str, params: &[(&str, Value)]) -> ResolvedEffect {
    let d = registry::get(kind).unwrap_or_else(|| panic!("{kind} not registered"));
    let mut p: BTreeMap<String, Value> = d.params.iter().map(|p| (p.name.to_string(), p.default.clone())).collect();
    for (k, v) in params {
        assert!(d.param_desc(k).is_some(), "{kind} has no {k}");
        p.insert(k.to_string(), v.clone());
    }
    ResolvedEffect { id: EffectId(1), kind: kind.into(), params: p, mask: None }
}

fn f(v: f64) -> Value {
    Value::Float(v)
}

fn b(v: bool) -> Value {
    Value::Bool(v)
}

fn wheel(deg: f64, r: f64) -> Value {
    let a = deg.to_radians();
    Value::Vec2([a.cos() * r, a.sin() * r])
}

fn curve(points: &[[f64; 2]], periodic: bool) -> Value {
    Value::Curve(Curve { points: points.to_vec(), periodic })
}

fn look(name: &str) -> Value {
    Value::Choice(name.into())
}

/// Eight bands: gray ramp, full and half saturation hue sweeps, a dark sweep, an HDR ramp to 4
/// with color, values slightly below 0, colors over an alpha ramp, and noise.
fn test_image(w: u32, h: u32) -> Vec<[f32; 4]> {
    let mut seed = 12345u32;
    let mut rnd = move || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as f32 / 16777216.0
    };
    let hue = |t: f32, s: f32, v: f32| {
        let k = |n: f32| {
            let k = (n + t * 6.0) % 6.0;
            v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)
        };
        [k(5.0), k(3.0), k(1.0)]
    };
    let mut px = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let t = x as f32 / (w - 1) as f32;
            let band = y * 8 / h;
            let n = rnd();
            px.push(match band {
                0 => [t, t, t, 1.0],
                1 => {
                    let c = hue(t, 1.0, 1.0);
                    [c[0], c[1], c[2], 1.0]
                }
                2 => {
                    let c = hue(t, 0.5, 0.85);
                    [c[0], c[1], c[2], 1.0]
                }
                3 => {
                    let c = hue(t, 0.8, 0.2);
                    [c[0], c[1], c[2], 1.0]
                }
                4 => {
                    let c = hue(t * 3.0 % 1.0, 0.3, 1.0);
                    [c[0] * t * 4.0, c[1] * t * 4.0, c[2] * t * 4.0, 1.0]
                }
                5 => [-0.05 + t * 0.1, -0.02, 0.04 - t * 0.08, 1.0],
                6 => {
                    let c = hue(t, 0.7, 0.9);
                    [c[0], c[1], c[2], (y % (h / 8)) as f32 / (h / 8) as f32]
                }
                _ => [n, rnd(), rnd(), 1.0],
            });
        }
    }
    px
}

/// The stand-alone passes one after another (what the compositor does today).
fn per_pass(g: &Gpu, effects: &[ResolvedEffect], input: &Frame, scale: f32) -> Frame {
    let mut enc = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("per pass") });
    let mut pool = TexturePool::default();
    let mut cur = Frame::new(g, input.width, input.height, "a");
    let mut src: Option<Frame> = None;
    for e in effects {
        let mut ctx = PassCtx { gpu: g, encoder: &mut enc, width: input.width, height: input.height, scale, local: razor_core::Time::ZERO, rate: Rate::FPS_30, pool: &mut pool, frame: [0.0; 4] };
        let pass = kit().0.iter().find(|p| p.kinds().contains(&e.kind.as_str())).unwrap();
        pass.apply(&mut ctx, e, src.as_ref().unwrap_or(input), &cur).unwrap();
        let next = Frame::new(g, input.width, input.height, "b");
        src = Some(std::mem::replace(&mut cur, next));
    }
    g.queue.submit([enc.finish()]);
    src.unwrap()
}

fn fused(g: &Gpu, effects: &[ResolvedEffect], input: &Frame, scale: f32) -> (Frame, FusedStats) {
    let out = Frame::new(g, input.width, input.height, "fused out");
    let mut enc = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("fused") });
    let mut pool = TexturePool::default();
    let stats = {
        let mut ctx = PassCtx { gpu: g, encoder: &mut enc, width: input.width, height: input.height, scale, local: razor_core::Time::ZERO, rate: Rate::FPS_30, pool: &mut pool, frame: [0.0; 4] };
        kit().1.apply(&mut ctx, effects, input, &out).unwrap()
    };
    g.queue.submit([enc.finish()]);
    (out, stats)
}

fn unpremul(p: [f32; 4]) -> [f32; 3] {
    if p[3] <= 0.0 { [0.0; 3] } else { [p[0] / p[3], p[1] / p[3], p[2] / p[3]] }
}

/// Rows of `test_image` holding values outside 0..1 (the HDR ramp and the negatives).
fn hdr_row(i: usize, w: u32, h: u32) -> bool {
    matches!((i as u32 / w) * 8 / h, 4 | 5)
}

fn display(p: [f32; 4]) -> [f32; 3] {
    let u = unpremul(p);
    let a = p[3].clamp(0.0, 1.0);
    [0, 1, 2].map(|k| u[k].clamp(0.0, 1.0) * a)
}

/// Difference on display values (straight alpha, clamped to 0..1: what is seen and exported).
fn ddiff(p: [f32; 4], q: [f32; 4]) -> f32 {
    let (a, b) = (display(p), display(q));
    (0..3).map(|k| (a[k] - b[k]).abs()).fold(0.0, f32::max)
}

/// Per pixel: how far the one-by-one result moves on display when a single intermediate frame
/// is off by one half-float step (up or down), summed over the intermediates. That is the
/// rounding noise the stand-alone passes already carry; where it is large (colors pushed far out
/// of gamut, where a tiny input change swings a channel near 0 a lot) no fused shader can match
/// them more closely than they match themselves.
fn noise(g: &Gpu, chain: &[ResolvedEffect], input: &Frame, reference: &[[f32; 4]], scale: f32) -> Vec<f32> {
    let (w, h) = (input.width, input.height);
    let mut sum = vec![0.0f32; reference.len()];
    for k in 1..chain.len() {
        let mid = read_frame(g, &per_pass(g, &chain[..k], input, scale));
        // Each channel rounds on its own: add up the response to each channel's step.
        let mut worst = vec![0.0f32; reference.len()];
        for ch in 0..3 {
            let mut resp = vec![0.0f32; reference.len()];
            for step in [1.0 + 1.0 / 1024.0, 1.0 - 1.0 / 1024.0] {
                let px: Vec<[f32; 4]> = mid
                    .iter()
                    .map(|p| {
                        let mut u = unpremul(*p);
                        u[ch] *= step;
                        [u[0], u[1], u[2], p[3]]
                    })
                    .collect();
                let moved = read_frame(g, &per_pass(g, &chain[k..], &upload(g, w, h, &px), scale));
                for (i, (p, q)) in reference.iter().zip(&moved).enumerate() {
                    resp[i] = resp[i].max(ddiff(*p, *q));
                }
            }
            for (x, r) in worst.iter_mut().zip(&resp) {
                *x += r;
            }
        }
        for (s, x) in sum.iter_mut().zip(&worst) {
            *s += x;
        }
    }
    sum
}

#[derive(Debug, Default)]
struct Report {
    /// Max display error over pixels where the passes' own noise is under 0.5/255.
    stable: f32,
    /// Max display error over all pixels.
    all: f32,
    /// Pixels at or over 1/255, how many of them are HDR or negative, and how many exceed
    /// 1/255 plus the passes' own noise (must be 0).
    over: usize,
    over_hdr: usize,
    unexplained: usize,
    pixels: usize,
}

fn report(w: u32, h: u32, a: &[[f32; 4]], b: &[[f32; 4]], noise: &[f32]) -> Report {
    let mut r = Report { pixels: a.len(), ..Default::default() };
    for (i, (p, q)) in a.iter().zip(b).enumerate() {
        let d = ddiff(*p, *q);
        r.all = r.all.max(d);
        if noise[i] < 0.5 / 255.0 {
            r.stable = r.stable.max(d);
        }
        if d >= 1.0 / 255.0 {
            r.over += 1;
            r.over_hdr += hdr_row(i, w, h) as usize;
            if d > 1.0 / 255.0 + noise[i] {
                r.unexplained += 1;
            }
        }
    }
    r
}

/// Per pass vs fused for one chain; asserts the bounds and returns the report.
fn check(g: &Gpu, name: &str, chain: &[ResolvedEffect], input: &Frame, scale: f32, save: bool) -> (Report, FusedStats) {
    let a = read_frame(g, &per_pass(g, chain, input, scale));
    let (out, stats) = fused(g, chain, input, scale);
    let b = read_frame(g, &out);
    let n = noise(g, chain, input, &a, scale);
    let r = report(input.width, input.height, &a, &b, &n);
    assert!(!stats.fell_back);
    assert!(r.stable < 1.0 / 255.0, "{name} at scale {scale}: {r:?}");
    assert_eq!(r.unexplained, 0, "{name} at scale {scale}: {r:?}");
    if save && scale == 1.0 {
        save_compare(name, input.width, input.height, &a, &b);
    }
    (r, stats)
}

fn save_compare(name: &str, w: u32, h: u32, a: &[[f32; 4]], b: &[[f32; 4]]) {
    let (sw, sh) = (w * 3, h);
    let mut data = vec![0u8; (sw * sh * 4) as usize];
    let to8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) as usize;
            let (p, q) = (a[i], b[i]);
            // Over mid gray so alpha shows.
            let over = |c: [f32; 4]| [0, 1, 2].map(|k| to8(c[k] + 0.5 * (1.0 - c[3])));
            let diff = [0, 1, 2].map(|k| to8((p[k] - q[k]).abs() * 64.0));
            for (tile, rgb) in [over(p), over(q), diff].into_iter().enumerate() {
                let o = ((y * sw + tile as u32 * w + x) * 4) as usize;
                data[o..o + 3].copy_from_slice(&rgb);
                data[o + 3] = 255;
            }
        }
    }
    let f = std::fs::File::create(out_dir().join(format!("{name}.png"))).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), sw, sh);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&data).unwrap();
}

/// A .cube with a 1D shaper and a 17^3 3D cube that twists hue and crushes blacks.
fn lut_file() -> String {
    let path = out_dir().join("twist.cube");
    let mut text = String::from("TITLE \"twist\"\nLUT_1D_SIZE 64\nLUT_3D_SIZE 17\n");
    for i in 0..64 {
        let x = i as f32 / 63.0;
        let y = x.powf(0.8);
        text.push_str(&format!("{y:.6} {y:.6} {y:.6}\n"));
    }
    for bi in 0..17 {
        for gi in 0..17 {
            for ri in 0..17 {
                let (r, g, b) = (ri as f32 / 16.0, gi as f32 / 16.0, bi as f32 / 16.0);
                let c = [(0.9 * r + 0.1 * g).powf(1.3), 0.8 * g + 0.2 * b, (b * 0.7 + r * 0.3).sqrt()];
                text.push_str(&format!("{:.6} {:.6} {:.6}\n", c[0], c[1], c[2]));
            }
        }
    }
    std::fs::write(&path, text).unwrap();
    path.to_string_lossy().into_owned()
}

fn chains() -> Vec<(&'static str, Vec<ResolvedEffect>)> {
    let lut = lut_file();
    let q_inline = |extra: &[(&str, Value)]| {
        let mut p = vec![("matte_blur", f(0.0)), ("saturation", f(150.0)), ("hue_shift", f(20.0)), ("exposure", f(0.4))];
        p.extend(extra.iter().cloned());
        effect("razor.color.qualifier", &p)
    };
    vec![
        (
            "typical",
            vec![
                effect("razor.color.basic", &[("exposure", f(0.4)), ("contrast", f(15.0)), ("temperature", f(8.0)), ("vibrance", f(20.0))]),
                effect("razor.color.wheels", &[("lift", wheel(200.0, 0.15)), ("gain", wheel(30.0, 0.1)), ("gamma_luma", f(0.1))]),
                effect("razor.color.curves", &[("master", curve(&[[0.0, 0.0], [0.25, 0.2], [0.75, 0.8], [1.0, 1.0]], false))]),
                effect("razor.color.creative", &[("look", look("teal_orange")), ("intensity", f(60.0))]),
                effect("razor.color.vignette", &[("amount", f(-30.0))]),
            ],
        ),
        (
            "all_twelve",
            vec![
                effect("razor.color.auto", &[("gain_r", f(1.1)), ("gain_b", f(0.9)), ("black", f(0.03)), ("white", f(0.95)), ("gamma", f(1.1))]),
                effect("razor.color.match", &[("ref_l", f(0.55)), ("ref_a", f(0.02)), ("ref_a_std", f(0.07)), ("ref_b_std", f(0.04)), ("match_luma", b(true))]),
                effect("razor.color.basic", &[("exposure", f(0.3)), ("contrast", f(20.0)), ("highlights", f(-30.0)), ("shadows", f(25.0)), ("saturation", f(110.0))]),
                effect("razor.color.wheels", &[("offset", wheel(120.0, 0.2)), ("lift_luma", f(0.05)), ("saturation", f(90.0))]),
                effect("razor.color.curves", &[("red", curve(&[[0.0, 0.05], [0.5, 0.55], [1.0, 1.0]], false))]),
                effect("razor.color.hue_curves", &[("hue_sat", curve(&[[0.0, 0.5], [0.33, 0.2], [0.66, 0.7]], true)), ("hue_hue", curve(&[[0.1, 0.55], [0.5, 0.5]], true))]),
                effect("razor.color.lut", &[("file", Value::Path(lut.clone())), ("intensity", f(70.0))]),
                effect("razor.color.creative", &[("look", look("faded_film")), ("faded_film", f(20.0)), ("shadow_tint", wheel(200.0, 0.3)), ("highlight_tint", wheel(40.0, 0.3))]),
                q_inline(&[]),
                effect("razor.color.vignette", &[("amount", f(-40.0)), ("roundness", f(-50.0))]),
                effect("razor.color.tint", &[("amount", f(30.0)), ("map_black", Value::Color(razor_core::Rgba { r: 0.1, g: 0.0, b: 0.2, a: 1.0 }))]),
                effect("razor.color.bw", &[("amount", f(25.0)), ("red", f(60.0)), ("green", f(30.0)), ("blue", f(10.0))]),
            ],
        ),
        (
            "extreme",
            vec![
                effect(
                    "razor.color.basic",
                    &[("exposure", f(3.0)), ("contrast", f(100.0)), ("highlights", f(-100.0)), ("shadows", f(100.0)), ("whites", f(100.0)), ("blacks", f(-100.0)), ("temperature", f(100.0)), ("tint", f(-100.0)), ("saturation", f(200.0)), ("vibrance", f(100.0))],
                ),
                effect("razor.color.wheels", &[("lift", wheel(10.0, 1.0)), ("gamma", wheel(250.0, 1.0)), ("gain", wheel(130.0, 1.0)), ("offset_luma", f(-2.0)), ("gamma_luma", f(-1.0)), ("gain_luma", f(1.0)), ("saturation", f(200.0))]),
                effect("razor.color.curves", &[("master", curve(&[[0.0, 1.0], [0.3, 0.0], [0.6, 1.0], [1.0, 0.0]], false)), ("blue", curve(&[[0.0, 0.0], [0.1, 1.0], [1.0, 1.0]], false))]),
                effect("razor.color.hue_curves", &[("hue_sat", curve(&[[0.0, 1.0], [0.5, 0.0]], true)), ("hue_luma", curve(&[[0.2, 1.0], [0.7, 0.0]], true)), ("sat_sat", curve(&[[0.0, 1.0], [1.0, 0.0]], false))]),
                effect("razor.color.vignette", &[("amount", f(100.0)), ("midpoint", f(0.0)), ("feather", f(0.0)), ("roundness", f(100.0))]),
                effect("razor.color.auto", &[("gain_r", f(2.0)), ("gain_g", f(0.5)), ("black", f(0.2)), ("white", f(0.4)), ("gamma", f(3.0))]),
            ],
        ),
        (
            "extreme_dark",
            vec![
                effect("razor.color.basic", &[("exposure", f(-5.0)), ("contrast", f(-100.0)), ("blacks", f(100.0)), ("saturation", f(0.0))]),
                effect("razor.color.match", &[("src_l", f(0.2)), ("src_l_std", f(0.05)), ("ref_l", f(0.8)), ("ref_l_std", f(0.3)), ("ref_a", f(0.2)), ("ref_b", f(-0.2)), ("match_luma", b(true))]),
                effect("razor.color.creative", &[("look", look("bleach_bypass")), ("vibrance", f(-100.0)), ("saturation", f(200.0)), ("tint_balance", f(100.0)), ("shadow_tint", wheel(0.0, 1.0))]),
                effect("razor.color.vignette", &[("amount", f(-100.0)), ("roundness", f(-100.0)), ("feather", f(100.0))]),
                effect("razor.color.tint", &[("amount", f(100.0)), ("map_white", Value::Color(razor_core::Rgba { r: 1.0, g: 0.6, b: 0.2, a: 1.0 }))]),
                effect("razor.color.bw", &[("amount", f(100.0)), ("red", f(200.0)), ("green", f(-100.0)), ("blue", f(150.0))]),
            ],
        ),
        (
            "blurred_qualifier_opens",
            vec![
                effect("razor.color.qualifier", &[("matte_blur", f(12.0)), ("saturation", f(0.0)), ("exposure", f(-1.0)), ("invert", b(true))]),
                effect("razor.color.basic", &[("contrast", f(30.0))]),
                q_inline(&[("hue_center", f(200.0)), ("clean_white", f(30.0))]),
                q_inline(&[("show_matte", b(true)), ("luma_on", b(false))]),
                effect("razor.color.wheels", &[("gain_luma", f(-0.3))]),
            ],
        ),
        (
            "sharpen_opens",
            vec![
                effect("razor.color.creative", &[("sharpen", f(100.0)), ("look", look("mono_contrast"))]),
                effect("razor.color.lut", &[("file", Value::Path(lut.clone())), ("intensity", f(100.0))]),
                effect("razor.color.basic", &[("saturation", f(150.0))]),
            ],
        ),
        (
            "defaults_skipped",
            vec![
                effect("razor.color.basic", &[]),
                effect("razor.color.wheels", &[("gamma_luma", f(0.3))]),
                effect("razor.color.curves", &[]),
                effect("razor.color.bw", &[("amount", f(0.0))]),
                effect("razor.color.match", &[("amount", f(80.0)), ("ref_b", f(0.05))]),
                effect("razor.color.lut", &[]),
            ],
        ),
    ]
}

#[test]
fn fused_matches_passes_one_by_one() {
    let Some(g) = gpu() else { return };
    let (w, h) = (640u32, 360u32);
    let px = test_image(w, h);
    let input = upload(g, w, h, &px);
    let (mut stable, mut all, mut over, mut pixels) = (0.0f32, 0.0f32, 0usize, 0usize);
    for (name, chain) in chains() {
        for scale in [1.0f32, 0.5] {
            assert_eq!(fusable_run(&chain, scale), chain.len(), "{name} should fuse whole");
            let (r, stats) = check(g, name, &chain, &input, scale, true);
            eprintln!(
                "{name:<24} x{scale}: max {:.3}/255 where the passes are stable, {:.3}/255 overall; {} px >= 1/255 ({} HDR/negative), 0 beyond the passes' own noise; passes {} -> {}, mattes {} -> {}",
                r.stable * 255.0,
                r.all * 255.0,
                r.over,
                r.over_hdr,
                stats.frame_passes_unfused,
                stats.frame_passes,
                stats.matte_passes_unfused,
                stats.matte_passes
            );
            stable = stable.max(r.stable);
            all = all.max(r.all);
            over += r.over;
            pixels += r.pixels;
        }
    }
    eprintln!(
        "chains: max {:.3}/255 where stable, {:.3}/255 overall, {over} of {pixels} px ({:.4}%) >= 1/255, all within the passes' own half-float noise",
        stable * 255.0,
        all * 255.0,
        over as f64 * 100.0 / pixels as f64
    );
}

#[test]
fn each_tool_alone_and_in_pairs_matches() {
    let Some(g) = gpu() else { return };
    let (w, h) = (320u32, 180u32);
    let input = upload(g, w, h, &test_image(w, h));
    // One active setting per tool, each followed by a basic so the fused shader really runs.
    let lut = lut_file();
    let tools = vec![
        effect("razor.color.basic", &[("exposure", f(-1.0)), ("contrast", f(-40.0))]),
        effect("razor.color.wheels", &[("gamma", wheel(70.0, 0.6))]),
        effect("razor.color.curves", &[("green", curve(&[[0.0, 0.2], [1.0, 0.7]], false))]),
        effect("razor.color.hue_curves", &[("luma_sat", curve(&[[0.0, 0.0], [1.0, 1.0]], false))]),
        effect("razor.color.lut", &[("file", Value::Path(lut))]),
        effect("razor.color.creative", &[("look", look("cool"))]),
        effect("razor.color.qualifier", &[("matte_blur", f(0.0)), ("temperature", f(-60.0))]),
        effect("razor.color.vignette", &[("amount", f(60.0))]),
        effect("razor.color.bw", &[]),
        effect("razor.color.tint", &[]),
        effect("razor.color.match", &[("ref_b", f(0.1))]),
        effect("razor.color.auto", &[("gamma", f(0.5))]),
    ];
    let (mut stable, mut all, mut over, mut pixels) = (0.0f32, 0.0f32, 0usize, 0usize);
    for a in &tools {
        for b in &tools {
            let chain = vec![a.clone(), b.clone()];
            let name = format!("{} then {}", a.kind, b.kind);
            let (r, stats) = check(g, &name, &chain, &input, 1.0, false);
            assert_eq!(stats.frame_passes, 1);
            stable = stable.max(r.stable);
            all = all.max(r.all);
            over += r.over;
            pixels += r.pixels;
        }
    }
    eprintln!(
        "144 pairs: max {:.3}/255 where stable, {:.3}/255 overall, {over} of {pixels} px ({:.4}%) >= 1/255, all within the passes' own half-float noise; {} fused shaders cached",
        stable * 255.0,
        all * 255.0,
        over as f64 * 100.0 / pixels as f64,
        kit().1.cached_shaders()
    );
}

#[test]
fn run_planning() {
    let basic = effect("razor.color.basic", &[("exposure", f(1.0))]);
    let sharpen = effect("razor.color.creative", &[("sharpen", f(20.0))]);
    let blurred_q = effect("razor.color.qualifier", &[]);
    let sharp_q = effect("razor.color.qualifier", &[("matte_blur", f(0.0))]);
    let mut masked = basic.clone();
    masked.mask = Some(razor_core::ResolvedMask { shapes: vec![] });
    let blur = effect("razor.blur.gaussian", &[]);
    let lut = effect("razor.color.lut", &[]);
    let vig = effect("razor.color.vignette", &[("amount", f(-30.0))]);

    // A run stops before a non-color or masked effect and before anything that reads neighbors.
    let stack = vec![basic.clone(), vig.clone(), sharp_q.clone(), blur.clone(), sharpen.clone(), basic.clone(), masked.clone(), blurred_q.clone(), basic.clone(), sharpen.clone()];
    assert_eq!(fusable_runs(&stack, 1.0), vec![0..3, 4..6, 7..9]);
    assert_eq!(fusable_run(&stack[3..], 1.0), 0);
    assert_eq!(fusable_run(&stack[6..], 1.0), 0);
    // Matte blur 1 px at quarter-scale preview is under the blur threshold: keyed inline.
    assert_eq!(fusable_run(&[basic.clone(), blurred_q.clone()], 1.0), 1);
    assert_eq!(fusable_run(&[basic.clone(), blurred_q.clone()], 0.25), 2);
    // Binding budget: seven LUTs (14 textures) fit, an eighth doesn't.
    assert_eq!(fusable_run(&vec![lut.clone(); 9], 1.0), 7);
    // Length cap.
    assert_eq!(fusable_run(&vec![basic.clone(); 40], 1.0), MAX_FUSED);
    assert_eq!(fusable_runs(&vec![basic.clone(); 40], 1.0), vec![0..16, 16..32, 32..40]);
}

#[test]
fn background_compile_falls_back_to_exact_passes() {
    let Some(g) = gpu() else { return };
    let (w, h) = (256u32, 144u32);
    let input = upload(g, w, h, &test_image(w, h));
    let (ps, fg) = passes_and_fused(g);
    let _ = ps;
    // A combination no other test uses, so it is compiled fresh here.
    let chain = vec![
        effect("razor.color.tint", &[("amount", f(40.0))]),
        effect("razor.color.auto", &[("gamma", f(1.4))]),
        effect("razor.color.tint", &[("amount", f(20.0))]),
        effect("razor.color.match", &[("ref_l", f(0.3))]),
    ];
    let run = |fg: &FusedGrade| {
        let out = Frame::new(g, w, h, "bg out");
        let mut enc = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        let mut pool = TexturePool::default();
        let stats = {
            let mut ctx = PassCtx { gpu: g, encoder: &mut enc, width: w, height: h, scale: 1.0, local: razor_core::Time::ZERO, rate: Rate::FPS_30, pool: &mut pool, frame: [0.0; 4] };
            fg.apply(&mut ctx, &chain, &input, &out).unwrap()
        };
        g.queue.submit([enc.finish()]);
        (read_frame(g, &out), stats)
    };
    let (first, s1) = run(&fg);
    assert!(s1.fell_back, "first sight should run the passes while the shader compiles");
    assert_eq!(s1.frame_passes, 4);
    let reference = read_frame(g, &per_pass(g, &chain, &input, 1.0));
    assert!(first == reference, "the fallback is exactly the stand-alone passes");
    let t = Instant::now();
    let (second, s2) = loop {
        let r = run(&fg);
        if !r.1.fell_back || t.elapsed().as_secs() > 60 {
            break r;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(!s2.fell_back, "compile never finished");
    assert_eq!(s2.frame_passes, 1);
    let n = noise(g, &chain, &input, &reference, 1.0);
    let r = report(w, h, &reference, &second, &n);
    assert!(r.stable < 1.0 / 255.0 && r.unexplained == 0, "{r:?}");
    eprintln!("background compile ready after {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
}

#[test]
fn savings_at_1080p() {
    let Some(g) = gpu() else { return };
    let (w, h) = (1920u32, 1080u32);
    let input = upload(g, w, h, &test_image(w, h));
    let out = Frame::new(g, w, h, "timing out");
    let chains = chains();
    let chain = &chains.iter().find(|c| c.0 == "typical").unwrap().1;
    let mut pool = TexturePool::default();
    let time = |pool: &mut TexturePool, fusedp: bool, n: usize| {
        let t = Instant::now();
        let mut enc = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        let mut stats = FusedStats::default();
        for _ in 0..n {
            let mut ctx = PassCtx { gpu: g, encoder: &mut enc, width: w, height: h, scale: 1.0, local: razor_core::Time::ZERO, rate: Rate::FPS_30, pool, frame: [0.0; 4] };
            if fusedp {
                stats = kit().1.apply(&mut ctx, chain, &input, &out).unwrap();
            } else {
                // Ping-pong through the pool like the compositor.
                let mut src: Option<Frame> = None;
                for (i, e) in chain.iter().enumerate() {
                    let last = i + 1 == chain.len();
                    let dst = if last { None } else { Some(ctx.pool.get(g, w, h)) };
                    let pass = kit().0.iter().find(|p| p.kinds().contains(&e.kind.as_str())).unwrap();
                    pass.apply(&mut ctx, e, src.as_ref().unwrap_or(&input), dst.as_ref().unwrap_or(&out)).unwrap();
                    if let Some(f) = src.take() {
                        ctx.pool.put(f);
                    }
                    src = dst;
                }
            }
        }
        g.queue.submit([enc.finish()]);
        let _ = g.device.poll(wgpu::PollType::wait_indefinitely());
        (t.elapsed().as_secs_f64() * 1000.0 / n as f64, stats)
    };
    // Warm both paths (pipelines, LUT bakes), then measure.
    time(&mut pool, false, 1);
    time(&mut pool, true, 1);
    let (unfused_ms, _) = time(&mut pool, false, 8);
    let (fused_ms, stats) = time(&mut pool, true, 8);
    let mb = |b: u64| b as f64 / 1e6;
    let saved = stats.bytes_saved(w, h);
    let per_pass_bytes = 16 * (w * h) as u64;
    eprintln!("1080p typical grade ({} effects): {} full-frame passes -> {}", chain.len(), stats.frame_passes_unfused, stats.frame_passes);
    eprintln!(
        "frame traffic {:.0} MB -> {:.0} MB per frame, {:.0} MB saved ({:.0} MB/s at 30 fps); at the R7's measured 8 GB/s that is {:.1} ms -> {:.1} ms",
        mb(per_pass_bytes * stats.frame_passes_unfused as u64),
        mb(per_pass_bytes * stats.frame_passes as u64),
        mb(saved),
        mb(saved) * 30.0,
        (per_pass_bytes * stats.frame_passes_unfused as u64) as f64 / 8e9 * 1000.0,
        (per_pass_bytes * stats.frame_passes as u64) as f64 / 8e9 * 1000.0
    );
    eprintln!("{} here: one by one {unfused_ms:.2} ms, fused {fused_ms:.2} ms ({:.2}x)", g.adapter_info.name, unfused_ms / fused_ms);
    assert_eq!(stats.frame_passes, 1);
    assert_eq!(saved, 4 * per_pass_bytes);
}



