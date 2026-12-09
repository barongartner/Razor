//! CPU reference checks for razor-fx: each pass is run on small synthetic patterns (odd sizes,
//! alpha edges, 1-pixel lines, values above 1) and compared with what it should do. Needs no
//! media files, so it runs anywhere a GPU (or lavapipe) opens.

mod harness;

use harness::*;
use razor_core::registry::{self, EffectKind};
use razor_core::{Rgba, Time, Value};
use razor_fx::ids;

/// f16 storage rounds to 11 significant bits.
const F16: f32 = 2.0e-3;

/// Round every value through f16, as an upload does.
fn q16(mut img: Img) -> Img {
    for c in img.px.iter_mut() {
        *c = c.map(|v| f16_to_f32(f32_to_f16(v)));
    }
    img
}

fn lerp4(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [0, 1, 2, 3].map(|k| a[k] + (b[k] - a[k]) * t)
}

/// Premultiplied pattern: color bars with a soft alpha ramp at the bottom, a transparent
/// corner, a 1-px white line and a superwhite (1.5) patch.
fn pattern_a(w: u32, h: u32) -> Img {
    let mut img = Img::new(w, h);
    let bars = [[1.0, 1.0, 1.0], [1.0, 1.0, 0.0], [0.0, 1.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, 0.0]];
    for y in 0..h {
        for x in 0..w {
            let c = bars[(x * 8 / w) as usize];
            let a = if y > h * 3 / 4 { 1.0 - (y - h * 3 / 4) as f32 / (h / 4) as f32 } else { 1.0 };
            let mut rgb = c;
            if x == w / 3 {
                rgb = [1.0; 3];
            }
            if x < w / 8 && y < h / 8 {
                rgb = [1.5, 1.5, 1.5];
            }
            let a = if x > w * 7 / 8 && y < h / 8 { 0.0 } else { a };
            img.set(x, y, [rgb[0] * a, rgb[1] * a, rgb[2] * a, a]);
        }
    }
    q16(img)
}

/// Horizontal gamma ramp, opaque.
fn pattern_b(w: u32, h: u32) -> Img {
    let mut img = Img::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let v = x as f32 / (w - 1) as f32;
            img.set(x, y, [v, 0.5 * (1.0 - v), (y as f32 / h as f32), 1.0]);
        }
    }
    q16(img)
}

fn all_ids(kind: EffectKind, prefix: &[&str]) -> Vec<&'static str> {
    registry::all().iter().filter(|d| d.kind == kind && prefix.iter().any(|p| d.id.starts_with(p))).map(|d| d.id).collect()
}

fn transition_ids() -> Vec<&'static str> {
    razor_fx::implemented().1
}

/// Two devices opened side by side (two instances: their device ids can be equal) must each get
/// their own pipelines.
#[test]
fn two_devices_do_not_share_pipelines() {
    let mut a = Env::new();
    let mut b = Env::new();
    let img = pattern_a(31, 17);
    for i in [0, 1, 0] {
        let env = if i == 0 { &mut a } else { &mut b };
        let f = env.upload(&img);
        let out = env.effect(&fx(ids::INVERT, &[("mix", fl(0.0))]), &f, 1.0);
        assert!(out.max_diff(&img) < F16);
    }
}

#[test]
fn dissolves_match_reference_math() {
    let mut env = Env::new();
    let (w, h) = (61, 37);
    let ai = pattern_a(w, h);
    let bi = pattern_b(w, h);
    let a = env.upload(&ai);
    let b = env.upload(&bi);
    for p in [0.25f32, 0.5, 0.8] {
        let got = env.transition(ids::CROSS_DISSOLVE, &tparams(ids::CROSS_DISSOLVE, &[]), p, Some(&a), Some(&b), w, h);
        let mut want = Img::new(w, h);
        for i in 0..want.px.len() {
            want.px[i] = lerp4(ai.px[i], bi.px[i], p);
        }
        assert!(got.max_diff(&want) < F16 * 2.0, "cross dissolve at {p}: {}", got.max_diff(&want));

        let got = env.transition(ids::DIP_TO_BLACK, &tparams(ids::DIP_TO_BLACK, &[]), p, Some(&a), Some(&b), w, h);
        let black = [0.0, 0.0, 0.0, 1.0];
        for i in 0..want.px.len() {
            want.px[i] = if p < 0.5 { lerp4(ai.px[i], black, p * 2.0) } else { lerp4(black, bi.px[i], p * 2.0 - 1.0) };
        }
        assert!(got.max_diff(&want) < F16 * 2.0, "dip at {p}: {}", got.max_diff(&want));
    }
}

/// A gradient from an opaque color to a transparent one must interpolate premultiplied, the
/// way compositors and CSS do: halfway it is the same red at half opacity, not a darker red.
/// A 1-px line blurred in linear light keeps its energy and position, and spreads to the
/// requested sigma, at odd frame sizes and through the downsampled path.
/// Blurring an opaque white shape on transparency must stay white where it is see-through
/// (premultiplied blur), never gray (straight-alpha blur gives a dark fringe).
#[test]
fn blurs_of_alpha_edges_keep_their_color() {
    let mut env = Env::new();
    let (w, h) = (97u32, 61u32);
    let mut img = Img::new(w, h);
    for y in 20..41 {
        for x in 30..67 {
            img.set(x, y, [1.0, 1.0, 1.0, 1.0]);
        }
    }
    let input = env.upload(&img);
    let cases = [
        fx(ids::GAUSSIAN_BLUR, &[("radius", fl(6.0))]),
        fx(ids::GAUSSIAN_BLUR, &[("radius", fl(40.0))]),
        fx(ids::BOX_BLUR, &[("radius", fl(5.0))]),
        fx(ids::DIRECTIONAL_BLUR, &[("length", fl(30.0))]),
        fx(ids::RADIAL_BLUR, &[("amount", fl(30.0))]),
        fx(ids::MOSAIC, &[("size", fl(7.0))]),
    ];
    for e in &cases {
        let out = env.effect(e, &input, 1.0);
        for c in &out.px {
            if c[3] > 0.02 {
                let s = c[0] / c[3];
                assert!((s - 1.0).abs() < 0.03, "{}: straight value {s} at alpha {}", e.kind, c[3]);
            }
            assert!(c[0] <= c[3] + F16, "{}: premultiplied rgb {} above alpha {}", e.kind, c[0], c[3]);
        }
    }
}

#[test]
fn simple_pixel_effects_match_cpu() {
    let mut env = Env::new();
    let (w, h) = (61u32, 37u32);
    let img = pattern_a(w, h);
    let input = env.upload(&img);
    let unpm = |c: [f32; 4]| if c[3] > 0.0001 { [c[0] / c[3], c[1] / c[3], c[2] / c[3]] } else { [0.0; 3] };
    // Posterize: floor(v * levels) / (levels - 1), on straight color.
    let out = env.effect(&fx(ids::POSTERIZE, &[("levels", fl(4.0))]), &input, 1.0);
    for (c, o) in img.px.iter().zip(&out.px) {
        let s = unpm(*c);
        for k in 0..3 {
            let q = ((s[k].clamp(0.0, 1.0) * 4.0).floor().min(3.0)) / 3.0;
            assert!((o[k] - q * c[3]).abs() < F16, "posterize {s:?} -> {o:?}");
        }
    }
    // Invert RGB: 1 - straight color, alpha kept.
    let out = env.effect(&fx(ids::INVERT, &[]), &input, 1.0);
    for (c, o) in img.px.iter().zip(&out.px) {
        let s = unpm(*c);
        for k in 0..3 {
            assert!((o[k] - (1.0 - s[k]).max(0.0) * c[3]).abs() < F16, "invert {s:?} -> {o:?}");
        }
        assert!((o[3] - c[3]).abs() < F16, "invert alpha {c:?} -> {o:?}");
    }
}

/// Every effect, generator and transition with each numeric param pushed to its range ends and
/// far past them stays finite (NaN or Inf in an f16 frame poisons every later blur).
#[test]
fn extreme_params_stay_finite() {
    let mut env = Env::new();
    let (w, h) = (45u32, 29u32);
    let img = pattern_a(w, h);
    let input = env.upload(&img);
    let other = env.upload(&pattern_b(w, h));
    let finite = |img: &Img| img.px.iter().all(|c| c.iter().all(|v| v.is_finite()));
    let mut bad = Vec::new();
    let video = razor_fx::implemented().0;
    let gens = razor_fx::implemented().2;
    let trans = transition_ids();
    for id in video.iter().chain(&gens).chain(&trans) {
        if *id == ids::STABILIZE {
            continue;
        }
        let d = registry::get(id).unwrap();
        for p in d.params.iter().filter(|p| matches!(p.default, Value::Float(_) | Value::Int(_))) {
            for v in [p.min, p.max, -1.0e6, 1.0e6, 0.0, f64::NAN, f64::INFINITY] {
                let e = fx(id, &[(p.name, fl(v))]);
                let out = if video.contains(id) {
                    env.effect(&e, &input, 1.0)
                } else if gens.contains(id) {
                    env.generate(&e, w, h, Time::from_secs(1.5))
                } else {
                    env.transition(id, &e.params, 0.37, Some(&input), Some(&other), w, h)
                };
                if !finite(&out) {
                    bad.push(format!("{id}.{} = {v}", p.name));
                }
            }
        }
        for p in d.params.iter().filter(|p| matches!(p.default, Value::Vec2(_))) {
            for v in [[f64::NAN, 0.5], [1.0e9, -1.0e9], [f64::INFINITY, 0.5]] {
                let e = fx(id, &[(p.name, Value::Vec2(v))]);
                let out = if video.contains(id) {
                    env.effect(&e, &input, 1.0)
                } else if gens.contains(id) {
                    env.generate(&e, w, h, Time::from_secs(1.5))
                } else {
                    env.transition(id, &e.params, 0.37, Some(&input), Some(&other), w, h)
                };
                if !finite(&out) {
                    bad.push(format!("{id}.{} = {v:?}", p.name));
                }
            }
        }
    }
    assert!(bad.is_empty(), "non-finite output: {bad:#?}");
}

/// Pixel-sized params follow ctx.scale: a half-size frame at scale 0.5 matches the full-size
/// result shrunk by 2.
#[test]
fn half_res_preview_matches_full_res() {
    let mut env = Env::new();
    let (w, h) = (240u32, 160u32);
    let mut img = Img::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let on_ = ((x / 20) + (y / 20)) % 2 == 0;
            let v = if on_ { 0.9 } else { 0.1 };
            img.set(x, y, [v, v * 0.5, 1.0 - v, 1.0]);
        }
    }
    let full = env.upload(&img);
    let half = env.upload(&img.shrink(2));
    let cases = [
        fx(ids::GAUSSIAN_BLUR, &[("radius", fl(12.0))]),
        fx(ids::BOX_BLUR, &[("radius", fl(8.0))]),
        fx(ids::DIRECTIONAL_BLUR, &[("length", fl(24.0))]),
        fx(ids::GLOW, &[("radius", fl(20.0)), ("threshold", fl(50.0))]),
        fx(ids::DROP_SHADOW, &[("distance", fl(10.0)), ("softness", fl(6.0))]),
        fx(ids::UNSHARP_MASK, &[("radius", fl(4.0))]),
    ];
    for e in &cases {
        let a = env.effect(e, &full, 1.0).shrink(2);
        let b = env.effect(e, &half, 0.5);
        let d = a.mean_diff(&b);
        assert!(d < 0.02, "{}: half-res preview differs from full res by {d} on average", e.kind);
    }
}

#[test]
fn generators_match_cpu() {
    let mut env = Env::new();
    let (w, h) = (63u32, 35u32);
    // Solid: exactly the premultiplied color.
    let img = env.generate(&fx(ids::SOLID, &[("color", Value::Color(Rgba { r: 0.2, g: 0.4, b: 0.6, a: 0.5 }))]), w, h, Time::ZERO);
    for c in &img.px {
        assert!((c[0] - 0.1).abs() < F16 && (c[1] - 0.2).abs() < F16 && (c[2] - 0.3).abs() < F16 && (c[3] - 0.5).abs() < F16, "{c:?}");
    }
    // Linear gradient without dither: start color at the start point, end color at the end.
    let e = fx(
        ids::LINEAR_GRADIENT,
        &[
            ("start", Value::Vec2([0.0, 0.5])),
            ("end", Value::Vec2([1.0, 0.5])),
            ("start_color", Value::Color(Rgba { r: 0.0, g: 0.0, b: 0.0, a: 1.0 })),
            ("end_color", Value::Color(Rgba { r: 1.0, g: 1.0, b: 1.0, a: 1.0 })),
            ("dither", on(false)),
            ("linear_blend", on(false)),
        ],
    );
    let img = env.generate(&e, w, h, Time::ZERO);
    for x in 0..w {
        let want = (x as f32 + 0.5) / w as f32;
        assert!((img.at(x, h / 2)[0] - want).abs() < F16, "gradient at {x}: {} want {want}", img.at(x, h / 2)[0]);
    }
    let _ = all_ids(EffectKind::Generator, &["razor.gen."]);
}

#[test]
fn transitions_are_exactly_a_at_zero_and_b_at_one() {
    let mut env = Env::new();
    let (w, h) = (61, 37);
    let ai = pattern_a(w, h);
    let bi = pattern_b(w, h);
    let a = env.upload(&ai);
    let b = env.upload(&bi);
    let mut bad = Vec::new();
    for kind in transition_ids() {
        let params = tparams(kind, &[]);
        for (p, want) in [(0.0, &ai), (1.0, &bi)] {
            let got = env.transition(kind, &params, p, Some(&a), Some(&b), w, h);
            let d = got.max_diff(want);
            if d > F16 * 1.5 {
                bad.push(format!("{kind} at {p}: max diff {d}"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn gradients_to_transparent_have_no_dark_fringe() {
    let mut env = Env::new();
    for (kind, from, to) in [
        (ids::LINEAR_GRADIENT, "start_color", "end_color"),
        (ids::RADIAL_GRADIENT, "inner_color", "outer_color"),
    ] {
        for linear in [false, true] {
            let e = fx(
                kind,
                &[
                    (from, Value::Color(Rgba { r: 1.0, g: 0.0, b: 0.0, a: 1.0 })),
                    (to, Value::Color(Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 })),
                    ("dither", on(false)),
                    ("linear_blend", on(linear)),
                ],
            );
            let img = env.generate(&e, 101, 57, Time::ZERO);
            for c in &img.px {
                if c[3] > 0.02 {
                    let r = c[0] / c[3];
                    assert!((r - 1.0).abs() < 0.01, "{kind} linear={linear}: straight red {r} at alpha {}", c[3]);
                }
            }
        }
    }
}

fn centroid_and_sigma(row: &[f32]) -> (f32, f32, f32) {
    let sum: f32 = row.iter().sum();
    let mean = row.iter().enumerate().map(|(i, v)| (i as f32 + 0.5) * v).sum::<f32>() / sum;
    let var = row.iter().enumerate().map(|(i, v)| (i as f32 + 0.5 - mean).powi(2) * v).sum::<f32>() / sum;
    (sum, mean, var.sqrt())
}

#[test]
fn gaussian_blur_of_a_line_keeps_energy_position_and_width() {
    let mut env = Env::new();
    for (w, h) in [(1081u32, 9u32), (257, 9)] {
        for x0 in [w / 2, w / 3 + 1] {
            let mut img = flat(w, h, [0.0, 0.0, 0.0, 1.0]);
            for y in 0..h {
                img.set(x0, y, [1.0, 1.0, 1.0, 1.0]);
            }
            let input = env.upload(&img);
            for radius in [3.0f64, 12.0, 30.0, 90.0] {
                let e = fx(ids::GAUSSIAN_BLUR, &[("radius", fl(radius)), ("direction", ch("horizontal"))]);
                let out = env.effect(&e, &input, 1.0);
                let row: Vec<f32> = (0..w).map(|x| srgb_to_linear(out.at(x, h / 2)[1])).collect();
                let (sum, mean, sigma) = centroid_and_sigma(&row);
                let want_sigma = radius as f32 / 3.0;
                assert!((sum - 1.0).abs() < 0.03, "{w}: radius {radius}: energy {sum}");
                // A 2x box decimation puts a lone pixel's mass half a pixel to one side (which
                // side alternates with its parity); anything more is a misaligned level.
                assert!((mean - (x0 as f32 + 0.5)).abs() < 0.55 + 0.02 * want_sigma, "{w}: radius {radius}: line at {} moved to {mean}", x0 as f32 + 0.5);
                assert!((sigma - want_sigma).abs() < 0.08 * want_sigma + 0.2, "{w}: radius {radius}: sigma {sigma}, want {want_sigma}");
            }
        }
    }
}

#[test]
fn transform_identity_and_flips_are_exact_at_odd_sizes() {
    let mut env = Env::new();
    let (w, h) = (61u32, 37u32);
    let img = pattern_a(w, h);
    let input = env.upload(&img);
    let id = env.effect(&fx(ids::TRANSFORM, &[]), &input, 1.0);
    for (i, (a, b)) in id.px.iter().zip(&img.px).enumerate() {
        assert!((0..4).all(|k| a[k] == b[k]), "identity transform at {},{}: {a:?} from {b:?}", i as u32 % w, i as u32 / w);
    }
    let fl_h = env.effect(&fx(ids::TRANSFORM, &[("flip_h", on(true))]), &input, 1.0);
    let fl_v = env.effect(&fx(ids::TRANSFORM, &[("flip_v", on(true))]), &input, 1.0);
    // Moved right by exactly 3 px.
    let mv = env.effect(&fx(ids::TRANSFORM, &[("position", Value::Vec2([0.5 + 3.0 / w as f64, 0.5]))]), &input, 1.0);
    for y in 0..h {
        for x in 3..w {
            assert_eq!(mv.at(x, y), img.at(x - 3, y), "3 px move at {x},{y}");
        }
    }
    for y in 0..h {
        for x in 0..w {
            assert_eq!(fl_h.at(x, y), img.at(w - 1 - x, y), "flip h at {x},{y}");
            assert_eq!(fl_v.at(x, y), img.at(x, h - 1 - y), "flip v at {x},{y}");
        }
    }
    // Mirror at the center: the right half is the left half reflected.
    let m = env.effect(&fx(ids::MIRROR, &[]), &input, 1.0);
    for y in 0..h {
        for x in 0..w / 2 {
            assert!((0..4).all(|k| (m.at(w - 1 - x, y)[k] - m.at(x, y)[k]).abs() < F16), "mirror at {x},{y}");
            assert_eq!(m.at(x, y), img.at(x, y), "mirror keeps the left half at {x},{y}");
        }
    }
}

/// Pixel effects that work on straight color give the same straight color at every alpha (a
/// darker or lighter result on soft edges is a premultiplied-alpha mistake). Rows: alpha 1, 0.5,
/// 0.1; each column one color, repeated 3 px wide so neighbourhood taps see the same color.
#[test]
fn pixel_effects_are_the_same_at_every_alpha() {
    let mut env = Env::new();
    let colors = [[0.9, 0.2, 0.1], [0.1, 0.8, 0.25], [0.5, 0.5, 0.5], [0.05, 0.1, 0.9], [1.0, 1.0, 1.0], [0.0, 0.0, 0.0], [0.85, 0.62, 0.5]];
    let alphas = [1.0f32, 0.5, 0.1];
    let (w, h) = (colors.len() as u32 * 3, alphas.len() as u32 * 3);
    let mut img = Img::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let c = colors[(x / 3) as usize];
            let a = alphas[(y / 3) as usize];
            img.set(x, y, [c[0] * a, c[1] * a, c[2] * a, a]);
        }
    }
    let img = q16(img);
    let input = env.upload(&img);
    let cases = [
        fx(ids::POSTERIZE, &[("levels", fl(7.0))]),
        fx(ids::INVERT, &[("channel", ch("luma"))]),
        fx(ids::LUMA_KEY, &[("threshold", fl(30.0)), ("softness", fl(20.0))]),
        fx(ids::CHROMA_KEY, &[]),
        fx(ids::SHARPEN, &[("amount", fl(80.0))]),
    ];
    for e in &cases {
        let out = env.effect(e, &input, 1.0);
        for (i, _) in colors.iter().enumerate() {
            let x = i as u32 * 3 + 1;
            let full = out.at(x, 1);
            for (r, a) in alphas.iter().enumerate().skip(1) {
                let o = out.at(x, r as u32 * 3 + 1);
                let k = o[3] / full[3].max(1e-6);
                assert!((k - a).abs() < 4e-3 || (full[3] < 1e-4 && o[3] < 1e-4), "{}: alpha {a} scaled the matte by {k}", e.kind);
                if o[3] > 1e-3 {
                    for c in 0..3 {
                        let (s1, s2) = (full[c] / full[3], o[c] / o[3]);
                        assert!((s1 - s2).abs() < 3e-3 / a * (1.0 + s1.abs()), "{} column {i}: straight {s1} at alpha 1, {s2} at alpha {a}", e.kind);
                    }
                }
            }
        }
    }
}

/// Drop shadow: a hard shadow is the input's alpha moved by the distance, in the shadow color,
/// under the input (premultiplied over).
#[test]
fn hard_drop_shadow_matches_cpu() {
    let mut env = Env::new();
    let (w, h) = (61u32, 37u32);
    let mut img = Img::new(w, h);
    for y in 8..20 {
        for x in 10..30 {
            img.set(x, y, [0.8, 0.8, 0.8, 1.0]);
        }
    }
    for x in 10..30 {
        img.set(x, 20, [0.4, 0.4, 0.4, 0.5]);
    }
    let input = env.upload(&img);
    let color = Rgba { r: 0.2, g: 0.1, b: 0.6, a: 1.0 };
    let e = fx(ids::DROP_SHADOW, &[("direction", fl(90.0)), ("distance", fl(5.0)), ("softness", fl(0.0)), ("opacity", fl(100.0)), ("color", Value::Color(color))]);
    let out = env.effect(&e, &input, 1.0);
    for y in 0..h {
        for x in 0..w {
            let c = img.at(x, y);
            let sa = if x >= 5 { img.at(x - 5, y)[3] } else { 0.0 };
            let sh = [color.r * sa, color.g * sa, color.b * sa, sa];
            let want: [f32; 4] = [0, 1, 2, 3].map(|k| c[k] + sh[k] * (1.0 - c[3]));
            let o = out.at(x, y);
            assert!((0..4).all(|k| (o[k] - want[k]).abs() < 3e-3), "shadow at {x},{y}: {o:?} want {want:?}");
        }
    }
}

/// Settings that change nothing leave the picture bit-exact (and skip the shader).
#[test]
fn neutral_settings_are_exact_copies() {
    let mut env = Env::new();
    let img = pattern_a(61, 37);
    let input = env.upload(&img);
    let cases = [
        fx(ids::TRANSFORM, &[]),
        fx(ids::TRANSFORM, &[("position", Value::Vec2([0.25, 0.5])), ("anchor", Value::Vec2([0.25, 0.5]))]),
        fx(ids::MOSAIC, &[("size", fl(1.0))]),
        fx(ids::INVERT, &[("mix", fl(0.0))]),
        fx(ids::DROP_SHADOW, &[("opacity", fl(0.0)), ("softness", fl(30.0))]),
    ];
    for e in &cases {
        let out = env.effect(e, &input, 1.0);
        assert!(out.px == img.px, "{} at neutral settings changed the picture by {}", e.kind, out.max_diff(&img));
    }
}
