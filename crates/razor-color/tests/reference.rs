//! CPU reference checks for razor-color on synthetic patterns (no media files): established
//! formulas (sRGB transfer, BT.709 luma, ACEScct log, .cube trilinear) computed here on the CPU
//! and compared with what the GPU passes produce.

use razor_color::util::{read_frame, upload};
use razor_color::*;
use razor_core::{EffectId, Rate, ResolvedEffect, Rgba, Time, Value, registry};
use razor_gpu::{Frame, Gpu, PassCtx, TexturePool, VideoPass, wgpu};
use std::collections::BTreeMap;
use std::sync::OnceLock;

fn gpu() -> &'static Gpu {
    static G: OnceLock<Gpu> = OnceLock::new();
    G.get_or_init(|| razor_gpu::open(std::env::var("RAZOR_GPU").ok().as_deref()).expect("open gpu"))
}

fn all_passes() -> &'static [Box<dyn VideoPass>] {
    static P: OnceLock<Vec<Box<dyn VideoPass>>> = OnceLock::new();
    P.get_or_init(|| passes(gpu()))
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

fn apply(e: &ResolvedEffect, input: &Frame, scale: f32) -> Frame {
    let g = gpu();
    let output = Frame::new(g, input.width, input.height, "test out");
    let mut enc = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("test") });
    let mut pool = TexturePool::default();
    {
        let mut ctx = PassCtx { gpu: g, encoder: &mut enc, width: input.width, height: input.height, scale, local: Time::ZERO, rate: Rate::FPS_30, pool: &mut pool, frame: [0.0; 4] };
        let pass = all_passes().iter().find(|p| p.kinds().contains(&e.kind.as_str())).unwrap();
        pass.apply(&mut ctx, e, input, &output).unwrap();
    }
    g.queue.submit([enc.finish()]);
    output
}

/// Straight-alpha pixels in, straight-alpha pixels out.
fn run(e: &ResolvedEffect, w: u32, h: u32, px: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let input = upload(gpu(), w, h, px);
    read_frame(gpu(), &apply(e, &input, 1.0))
}

fn s2l(c: f32) -> f32 {
    let a = c.abs();
    let l = if a <= 0.04045 { a / 12.92 } else { ((a + 0.055) / 1.055).powf(2.4) };
    l.copysign(c)
}

fn l2s(l: f32) -> f32 {
    let a = l.abs();
    let c = if a <= 0.0031308 { a * 12.92 } else { 1.055 * a.powf(1.0 / 2.4) - 0.055 };
    c.copysign(l)
}

const Y709: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// A spread of colors: grays, primaries, secondaries, a skin tone, near-black, superwhite.
fn swatches() -> Vec<[f32; 3]> {
    let mut v = vec![
        [0.0, 0.0, 0.0],
        [1.0, 1.0, 1.0],
        [0.5, 0.5, 0.5],
        [0.18, 0.18, 0.18],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 1.0],
        [1.0, 0.0, 1.0],
        [0.85, 0.62, 0.5],
        [0.02, 0.01, 0.03],
        [1.2, 1.1, 1.05],
    ];
    for i in 0..19 {
        let t = i as f32 / 18.0;
        v.push([t, (t * 3.0).fract(), 1.0 - t]);
    }
    v
}

fn opaque(c: &[[f32; 3]]) -> Vec<[f32; 4]> {
    c.iter().map(|c| [c[0], c[1], c[2], 1.0]).collect()
}

fn close(a: f32, b: f32, tol: f32) -> bool {
    (a - b).abs() <= tol * (1.0 + b.abs())
}

#[test]
fn bw_and_tint_match_cpu() {
    let sw = swatches();
    let n = sw.len() as u32;
    let out = run(&effect("razor.color.bw", &[("red", f(30.0)), ("green", f(59.0)), ("blue", f(11.0))]), n, 1, &opaque(&sw));
    for (c, o) in sw.iter().zip(&out) {
        let l = c.map(s2l);
        let y = l[0] * 0.30 + l[1] * 0.59 + l[2] * 0.11;
        let want = l2s(y);
        assert!((0..3).all(|k| close(o[k], want, 4e-3)), "bw {c:?}: {o:?} want {want}");
    }
    let black = Rgba { r: 0.1, g: 0.0, b: 0.2, a: 1.0 };
    let white = Rgba { r: 1.0, g: 0.9, b: 0.6, a: 1.0 };
    let out = run(&effect("razor.color.tint", &[("map_black", Value::Color(black)), ("map_white", Value::Color(white))]), n, 1, &opaque(&sw));
    let (bl, wl) = ([black.r, black.g, black.b].map(s2l), [white.r, white.g, white.b].map(s2l));
    for (c, o) in sw.iter().zip(&out) {
        let l = c.map(s2l);
        let y = (l[0] * Y709[0] + l[1] * Y709[1] + l[2] * Y709[2]).max(0.0);
        for k in 0..3 {
            let want = l2s(bl[k] + (wl[k] - bl[k]) * y);
            assert!(close(o[k], want, 4e-3), "tint {c:?}: {o:?} channel {k} want {want}");
        }
    }
}

#[test]
fn exposure_and_contrast_match_cpu() {
    let sw = swatches();
    let n = sw.len() as u32;
    // Exposure +1 stop doubles linear light.
    let out = run(&effect("razor.color.basic", &[("exposure", f(1.0))]), n, 1, &opaque(&sw));
    for (c, o) in sw.iter().zip(&out) {
        for k in 0..3 {
            let want = l2s(2.0 * s2l(c[k]));
            assert!(close(o[k], want, 4e-3), "exposure {c:?}: {o:?} want {want}");
        }
    }
    // Contrast scales ACEScct log values around the pivot (middle gray stays put).
    let log = |x: f32| if x <= 0.0078125 { 10.5402377 * x + 0.0729055341 } else { (x.max(1e-10).log2() + 9.72) / 17.52 };
    let unlog = |y: f32| if y <= 0.155251141 { (y - 0.0729055341) / 10.5402377 } else { (y * 17.52 - 9.72).min(30.0).exp2() };
    let k = (50.0f32 / 100.0 * 0.75).exp2();
    let pivot = 0.4135884;
    let out = run(&effect("razor.color.basic", &[("contrast", f(50.0))]), n, 1, &opaque(&sw));
    for (c, o) in sw.iter().zip(&out) {
        for ch in 0..3 {
            let want = l2s(unlog((log(s2l(c[ch])) - pivot) * k + pivot));
            assert!(close(o[ch], want, 5e-3), "contrast {c:?}: {o:?} channel {ch} want {want}");
        }
    }
}

/// Auto Color and Match Color solve against `auto::BasicModel` on the CPU; it has to be the
/// same grade the GPU draws, for every slider.
#[test]
fn basic_model_matches_the_gpu_pass() {
    use razor_color::auto::{BasicModel, BasicParams};
    let sw: Vec<[f32; 3]> = swatches().into_iter().map(|c| c.map(|v| v.min(1.0))).collect();
    let n = sw.len() as u32;
    let cases = [
        BasicParams { temperature: -60.0, tint: 15.0, ..Default::default() },
        BasicParams { temperature: 45.0, tint: -30.0, exposure: 0.7, ..Default::default() },
        BasicParams { exposure: -0.8, contrast: 35.0, whites: 40.0, blacks: -50.0, ..Default::default() },
        BasicParams { highlights: -60.0, shadows: 55.0, saturation: 130.0, vibrance: 40.0, ..Default::default() },
        BasicParams { exposure: 1.2, contrast: -25.0, temperature: -100.0, tint: 100.0, saturation: 70.0, vibrance: -30.0, highlights: 20.0, shadows: -20.0, whites: -10.0, blacks: 10.0 },
    ];
    for p in cases {
        let vals = p.values();
        let e = effect("razor.color.basic", &vals.iter().map(|(k, v)| (*k, v.clone())).collect::<Vec<_>>());
        let out = run(&e, n, 1, &opaque(&sw));
        let m = BasicModel::new(&p);
        for (c, o) in sw.iter().zip(&out) {
            let want = m.apply(*c);
            for k in 0..3 {
                assert!(close(o[k], want[k], 6e-3), "{p:?} {c:?}: gpu {o:?} cpu {want:?}");
            }
        }
    }
}

/// Straight colors in, so a pass that unpremultiplies, grades and re-premultiplies gives the
/// same straight color at every alpha. A dark or bright fringe on soft edges means it doesn't.
#[test]
fn grades_are_the_same_at_every_alpha() {
    let sw = swatches();
    let alphas = [1.0f32, 0.5, 0.1];
    let mut px = Vec::new();
    for a in alphas {
        px.extend(sw.iter().map(|c| [c[0], c[1], c[2], a]));
    }
    let (w, h) = (sw.len() as u32, alphas.len() as u32);
    let cases = [
        effect("razor.color.basic", &[("exposure", f(0.7)), ("contrast", f(30.0)), ("saturation", f(140.0)), ("highlights", f(-40.0)), ("temperature", f(20.0))]),
        effect("razor.color.wheels", &[("lift_luma", f(0.1)), ("gain_luma", f(-0.2)), ("gamma_luma", f(0.15))]),
        effect("razor.color.bw", &[]),
        effect("razor.color.tint", &[]),
        effect("razor.color.qualifier", &[("exposure", f(1.0)), ("hue_on", Value::Bool(false))]),
        effect("razor.color.creative", &[("look", Value::Choice(looks::LOOK_NAMES[0].into())), ("faded_film", f(40.0))]),
        effect("razor.color.auto", &[("gain_r", f(1.2)), ("black", f(0.05)), ("gamma", f(1.3))]),
        effect("razor.color.curves", &[("master", Value::Curve(razor_core::Curve { points: vec![[0.0, 0.1], [0.5, 0.6], [1.0, 0.9]], periodic: false }))]),
        effect("razor.color.hue_curves", &[("hue_sat", Value::Curve(razor_core::Curve { points: vec![[0.0, 0.8], [0.5, 0.3]], periodic: true }))]),
        effect("razor.color.match", &[("src_a", f(0.02)), ("ref_a", f(-0.01)), ("src_l_std", f(0.1)), ("ref_l_std", f(0.15)), ("match_luma", Value::Bool(true))]),
    ];
    for e in &cases {
        let out = run(e, w, h, &px);
        for (i, c) in sw.iter().enumerate() {
            let full = out[i];
            for row in 1..h as usize {
                let o = out[row * w as usize + i];
                let a = alphas[row];
                // f16 rounding of premultiplied values grows by 1 / alpha after unpremultiplying.
                let tol = 2e-3 / a;
                assert!((o[3] - a).abs() < 2e-3, "{}: alpha {a} became {}", e.kind, o[3]);
                assert!((0..3).all(|k| (o[k] - full[k]).abs() <= tol * (1.0 + full[k].abs())), "{} on {c:?}: alpha 1 gives {full:?}, alpha {a} gives {o:?}", e.kind);
            }
        }
    }
}

fn write_cube(name: &str, text: &str) -> String {
    let dir = std::env::temp_dir().join("razor-color-reference");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p.to_string_lossy().into_owned()
}

/// Trilinear lookup straight from the .cube convention: red changes fastest.
fn cube_trilinear(n: usize, data: &[[f32; 3]], c: [f32; 3]) -> [f32; 3] {
    let s = (n - 1) as f32;
    let p = c.map(|v| v.clamp(0.0, 1.0) * s);
    let i = p.map(|v| (v.floor() as usize).min(n - 2));
    let t = [p[0] - i[0] as f32, p[1] - i[1] as f32, p[2] - i[2] as f32];
    let at = |r: usize, g: usize, b: usize| data[r + n * (g + n * b)];
    let mut out = [0.0; 3];
    for (db, wb) in [(0, 1.0 - t[2]), (1, t[2])] {
        for (dg, wg) in [(0, 1.0 - t[1]), (1, t[1])] {
            for (dr, wr) in [(0, 1.0 - t[0]), (1, t[0])] {
                let v = at(i[0] + dr, i[1] + dg, i[2] + db);
                for k in 0..3 {
                    out[k] += v[k] * wr * wg * wb;
                }
            }
        }
    }
    out
}

/// A LUT that is not symmetric in r, g, b (so a transposed table shows) and not linear (so the
/// interpolation shows), read back against a CPU trilinear lookup.
#[test]
fn lut_orientation_and_trilinear_match_cpu() {
    let n = 9;
    let func = |r: f32, g: f32, b: f32| [g * g, 0.2 + 0.7 * b, (r * 0.9 + 0.1 * g).sqrt()];
    let mut text = format!("TITLE \"reference\"\nLUT_3D_SIZE {n}\n");
    let mut data = Vec::new();
    for b in 0..n {
        for g in 0..n {
            for r in 0..n {
                let s = (n - 1) as f32;
                let c = func(r as f32 / s, g as f32 / s, b as f32 / s);
                text += &format!("{} {} {}\n", c[0], c[1], c[2]);
                data.push(c);
            }
        }
    }
    let path = write_cube("asym.cube", &text);
    let sw: Vec<[f32; 3]> = swatches().into_iter().filter(|c| c.iter().all(|v| (0.0..=1.0).contains(v))).collect();
    let out = run(&effect("razor.color.lut", &[("file", Value::Path(path))]), sw.len() as u32, 1, &opaque(&sw));
    for (c, o) in sw.iter().zip(&out) {
        let want = cube_trilinear(n, &data, *c);
        assert!((0..3).all(|k| (o[k] - want[k]).abs() < 3e-3), "LUT {c:?}: GPU {o:?}, CPU {want:?}");
    }
}

/// Every color pass with each numeric param at its range ends, far past them, or not a number
/// at all (degenerate keyframe math) stays finite: one NaN pixel poisons every blur after it.
#[test]
fn extreme_params_stay_finite() {
    let sw = swatches();
    let mut px = opaque(&sw);
    px.extend(sw.iter().map(|c| [c[0], c[1], c[2], 0.3]));
    px.push([0.0, 0.0, 0.0, 0.0]);
    px.push([-0.1, 0.5, 2.0, 1.0]);
    let (w, h) = (px.len() as u32, 1);
    let mut bad = Vec::new();
    for id in KINDS {
        let d = registry::get(id).unwrap();
        for p in d.params.iter().filter(|p| matches!(p.default, Value::Float(_) | Value::Int(_))) {
            for v in [p.min, p.max, -1.0e6, 1.0e6, 0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                let e = effect(id, &[(p.name, f(v))]);
                let out = run(&e, w, h, &px);
                if out.iter().any(|c| c.iter().any(|v| !v.is_finite())) {
                    bad.push(format!("{id}.{} = {v}", p.name));
                }
            }
        }
    }
    assert!(bad.is_empty(), "non-finite output: {bad:#?}");
}

/// Waveform and parade have no empty or doubled columns (every output column
/// gathers the same share of frame columns), at widths above and below the sampled column count.
#[test]
fn portrait_scopes_have_even_columns() {
    let mut scopes = Scopes::new(gpu());
    for (w, h, kind, out_w) in [
        (1080u32, 1920u32, ScopeKind::Waveform, 600u32),
        (1080, 1920, ScopeKind::Waveform, 512),
        (1080, 1920, ScopeKind::Parade, 900),
        (1920, 1080, ScopeKind::Waveform, 1024),
    ] {
        let px: Vec<[f32; 4]> = (0..w * h)
            .map(|i| {
                let y = (i / w) as f32 / h as f32;
                [y, 0.5 * y, 1.0 - y, 1.0]
            })
            .collect();
        let frame = upload(gpu(), w, h, &px);
        let s = scopes.compute(gpu(), &frame, kind, out_w, 256);
        let cols = if kind == ScopeKind::Parade { 4..out_w / 3 - 4 } else { 4..out_w - 4 };
        let sums: Vec<u32> = cols.map(|x| (0..256u32).map(|y| s.pixels[((y * out_w + x) * 4 + 1) as usize] as u32).sum()).collect();
        let (lo, hi) = (*sums.iter().min().unwrap() as f32, *sums.iter().max().unwrap() as f32);
        assert!(hi / lo < 1.03, "{} of {w}x{h} at {out_w}: columns vary {lo}..{hi}", kind.name());
    }
}

/// A NaN or infinite param falls back to its default instead of turning the frame into a
/// clipped white or black flash.
#[test]
fn non_finite_params_fall_back_to_defaults() {
    let sw = swatches();
    let px = opaque(&sw);
    let (w, h) = (px.len() as u32, 1);
    let mut bad = Vec::new();
    for id in KINDS {
        let base = run(&effect(id, &[]), w, h, &px);
        let d = registry::get(id).unwrap();
        for p in d.params.iter().filter(|p| matches!(p.default, Value::Float(_))) {
            for v in [f64::NAN, f64::INFINITY] {
                let out = run(&effect(id, &[(p.name, f(v))]), w, h, &px);
                let diff = out.iter().zip(&base).map(|(a, b)| (0..4).map(|k| (a[k] - b[k]).abs()).fold(0.0, f32::max)).fold(0.0, f32::max);
                if !(diff < 1e-3) {
                    bad.push(format!("{id}.{} = {v}: differs from the default by {diff}", p.name));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
