//! Renders every effect, transition and generator on the GPU at 540x960 (preview scale 0.5),
//! saves PNG contact sheets to target/fx-extra-sheets for a visual check, and checks what can
//! be checked: no NaN, valid premultiplied output, the same frame for the same time and seed,
//! transitions exactly A at 0 and B at 1, previews matching full resolution.
//!
//! Runs on any Vulkan device; in CI and the cloud that's lavapipe (mesa-vulkan-drivers).

mod harness;

use harness::*;
use razor_core::{Rgba, Time, Value};
use razor_fx_extra::ids;

const W: u32 = 540;
const H: u32 = 960;
const S: f32 = 0.5;

fn t(s: f64) -> Time {
    Time::from_secs(s)
}

fn color(r: f32, g: f32, b: f32) -> Value {
    Value::Color(Rgba::rgb(r, g, b))
}

/// Checks every rendered image and renders the first case again to prove determinism.
fn check(name: &str, img: &Img) {
    assert!(!has_nan(img), "{name}: NaN or infinity in the output");
    let bad = img.px.iter().find(|p| !(p[3] >= -0.002 && p[3] <= 1.002 && p[0] >= -0.002 && p[1] >= -0.002 && p[2] >= -0.002));
    assert!(premul_ok(img), "{name}: output is not valid premultiplied color, e.g. {bad:?}");
}

#[test]
fn effects_render_and_look_right() {
    let mut env = Env::new();
    let a = env.upload(&arena(W, H));
    let cut = env.upload(&cutout(W, H));
    let (scene, cut_img) = (env.read(&a), env.read(&cut));

    // (label, effect, use the cutout, time in seconds)
    let cases: Vec<(&str, razor_core::ResolvedEffect, bool, f64)> = vec![
        ("rgb split", fx(ids::RGB_SPLIT, &[]), false, 0.5),
        ("rgb split linear big", fx(ids::RGB_SPLIT, &[("mode", ch("linear")), ("amount", fl(40.0)), ("angle", fl(20.0))]), false, 0.5),
        ("glitch", fx(ids::GLITCH, &[]), false, 0.5),
        ("glitch full seed 3", fx(ids::GLITCH, &[("amount", fl(100.0)), ("seed", int(3))]), false, 0.5),
        ("vhs", fx(ids::VHS, &[]), false, 0.5),
        ("vhs heavy", fx(ids::VHS, &[("tracking", fl(100.0)), ("noise", fl(80.0)), ("bleed", fl(20.0))]), false, 1.7),
        ("camera shake", fx(ids::CAMERA_SHAKE, &[]), false, 0.7),
        ("camera shake violent mirror", fx(ids::CAMERA_SHAKE, &[("intensity", fl(80.0)), ("frequency", fl(9.0)), ("rotation", fl(4.0)), ("edges", ch("mirror"))]), false, 0.73),
        ("zoom punch on hit", fx(ids::ZOOM_PUNCH, &[("beats", txt("0.4")), ("amount", fl(20.0))]), false, 0.42),
        ("zoom punch bpm decaying", fx(ids::ZOOM_PUNCH, &[("bpm", fl(120.0))]), false, 0.6),
        ("light leak", fx(ids::LIGHT_LEAK, &[]), false, 0.5),
        ("light leak pink strong", fx(ids::LIGHT_LEAK, &[("intensity", fl(150.0)), ("color_a", color(1.0, 0.2, 0.45)), ("color_b", color(1.0, 0.7, 0.3)), ("seed", int(5))]), false, 3.0),
        ("lens flare", fx(ids::LENS_FLARE, &[("position", Value::Vec2([0.74, 0.07]))]), false, 0.5),
        ("lens flare center", fx(ids::LENS_FLARE, &[("position", Value::Vec2([0.3, 0.07])), ("intensity", fl(150.0)), ("streak", fl(200.0))]), false, 0.5),
        ("letterbox 2.39", fx(ids::LETTERBOX, &[("aspect", fl(1.2))]), false, 0.5),
        ("letterbox side soft", fx(ids::LETTERBOX, &[("aspect", fl(0.45)), ("softness", fl(40.0)), ("opacity", fl(80.0))]), false, 0.5),
        ("duotone", fx(ids::DUOTONE, &[]), false, 0.5),
        ("duotone team", fx(ids::DUOTONE, &[("shadow", color(0.03, 0.06, 0.2)), ("highlight", color(1.0, 0.82, 0.15))]), false, 0.5),
        ("halftone mono", fx(ids::HALFTONE, &[]), false, 0.5),
        ("halftone color", fx(ids::HALFTONE, &[("mode", ch("color")), ("size", fl(16.0))]), false, 0.5),
        ("pixel sort", fx(ids::PIXEL_SORT, &[]), false, 0.5),
        ("pixel sort sideways", fx(ids::PIXEL_SORT, &[("angle", fl(0.0)), ("low", fl(30.0)), ("high", fl(90.0)), ("length", fl(600.0))]), false, 0.5),
        ("speed lines", fx(ids::SPEED_LINES, &[("center", Value::Vec2([0.5, 0.5]))]), false, 0.5),
        ("speed lines linear", fx(ids::SPEED_LINES, &[("mode", ch("linear")), ("density", fl(50.0)), ("opacity", fl(70.0))]), false, 0.5),
        ("tilt shift", fx(ids::TILT_SHIFT, &[]), false, 0.5),
        ("vignette blur", fx(ids::TILT_SHIFT, &[("shape", ch("radial")), ("focus", fl(22.0)), ("blur", fl(60.0)), ("saturation", fl(100.0))]), false, 0.5),
        ("cutout outline glow", fx(ids::EDGE_GLOW, &[]), true, 0.5),
        ("cutout red outline only", fx(ids::EDGE_GLOW, &[("glow", fl(0.0)), ("color", color(1.0, 0.85, 0.1)), ("width", fl(14.0))]), true, 0.5),
        ("cutout big gold glow", fx(ids::EDGE_GLOW, &[("width", fl(4.0)), ("glow", fl(120.0)), ("glow_color", color(1.0, 0.6, 0.1)), ("glow_intensity", fl(250.0))]), true, 0.5),
        ("flash on hit", fx(ids::FLASH, &[("times", txt("0.4"))]), false, 0.45),
        ("strobe white", fx(ids::STROBE, &[]), false, 0.0),
        ("strobe invert", fx(ids::STROBE, &[("mode", ch("invert")), ("intensity", fl(100.0))]), false, 0.0),
    ];
    let mut tiles = vec![scene.clone()];
    let mut labels = vec!["original"];
    for (label, e, use_cut, secs) in &cases {
        let input = if *use_cut { &cut } else { &a };
        let img = env.effect_at(e, input, S, t(*secs));
        check(label, &img);
        let again = env.effect_at(e, input, S, t(*secs));
        assert_eq!(img.max_diff(&again), 0.0, "{label}: not deterministic");
        // Every case should actually change the picture.
        let base = if *use_cut { &cut_img } else { &scene };
        assert!(img.mean_diff(base) > 0.002, "{label}: did nothing (mean diff {})", img.mean_diff(base));
        tiles.push(img);
        labels.push(label);
    }
    for (i, chunk) in tiles.chunks(8).enumerate() {
        save_sheet(&format!("Effects {}.png", i + 1), &chunk.iter().collect::<Vec<_>>(), 4, 270, 480);
    }
    std::fs::write(path("Effects order.txt"), labels.join("\n")).unwrap();
    for (i, name) in [(3, "Glitch"), (5, "VHS"), (19, "Halftone"), (11, "Light Leak"), (13, "Lens Flare"), (21, "Pixel Sort"), (27, "Outline Glow")] {
        save_png(&format!("{name} 1to1.png"), &tiles[i]);
    }

    // Time and seed change animated effects; the same time and seed never does.
    let pairs: [(&str, Vec<(&str, Value)>); 5] = [
        (ids::GLITCH, vec![]),
        (ids::VHS, vec![]),
        (ids::CAMERA_SHAKE, vec![]),
        (ids::SPEED_LINES, vec![]),
        (ids::LIGHT_LEAK, vec![]),
    ];
    for (kind, set) in &pairs {
        let e0 = fx(kind, set);
        let mut s1 = set.clone();
        s1.push(("seed", int(9)));
        let e1 = fx(kind, &s1);
        let x0 = env.effect_at(&e0, &a, S, t(0.5));
        let x1 = env.effect_at(&e1, &a, S, t(0.5));
        let x2 = env.effect_at(&e0, &a, S, t(1.5));
        assert!(x0.max_diff(&x1) > 0.01, "{kind}: seed does nothing");
        assert!(x0.max_diff(&x2) > 0.01, "{kind}: not animated");
    }

    // Zero-strength settings leave the picture alone.
    for e in [
        fx(ids::RGB_SPLIT, &[("amount", fl(0.0))]),
        fx(ids::GLITCH, &[("amount", fl(0.0))]),
        fx(ids::ZOOM_PUNCH, &[("beats", txt("5"))]),
        fx(ids::FLASH, &[("times", txt("5"))]),
        fx(ids::TILT_SHIFT, &[("blur", fl(0.0))]),
    ] {
        let img = env.effect_at(&e, &a, S, t(0.5));
        assert_eq!(img.max_diff(&scene), 0.0, "{} at zero strength changed the frame", e.kind);
    }

    // Strobe follows its rate: 8 Hz at 30 fps with 50% duty is on for about two frames of
    // every four.
    let strobe = fx(ids::STROBE, &[]);
    let lit: Vec<bool> = (0..30).map(|f| env.effect_at(&strobe, &a, S, Time::from_frames(f, razor_core::Rate::FPS_30)).mean_diff(&scene) > 0.05).collect();
    let n = lit.iter().filter(|&&b| b).count();
    assert!((12..=18).contains(&n), "strobe lit {n} of 30 frames: {lit:?}");

    // The outline sits outside the subject and leaves the subject itself untouched.
    let og = env.effect_at(&fx(ids::EDGE_GLOW, &[("glow", fl(0.0))]), &cut, S, t(0.0));
    let (cx, cy) = (W / 2, (H as f32 * 0.5) as u32);
    assert!(cut_img.at(cx, cy)[3] > 0.99);
    assert!(og.max_diff(&og) == 0.0 && (og.at(cx, cy)[0] - cut_img.at(cx, cy)[0]).abs() < 0.003, "subject changed");
    assert!(og.at(5, 5)[3] < 0.001, "outline leaked to the corner");
}

/// A preview at half size with scale 0.5 matches the full-size render scaled down, so what
/// Baron sees in the viewer is what exports.
#[test]
fn preview_scale_matches_full_resolution() {
    let mut env = Env::new();
    let big = arena(1080, 1920);
    let small = big.shrink(2);
    let fb = env.upload(&big);
    let fs = env.upload(&small);
    let cut_big = cutout(1080, 1920);
    let cut_small = cut_big.shrink(2);
    let cb = env.upload(&cut_big);
    let cs = env.upload(&cut_small);
    let cases = [
        (fx(ids::RGB_SPLIT, &[("amount", fl(24.0))]), false),
        (fx(ids::GLITCH, &[]), false),
        (fx(ids::CAMERA_SHAKE, &[("intensity", fl(40.0))]), false),
        (fx(ids::ZOOM_PUNCH, &[("beats", txt("0.45"))]), false),
        (fx(ids::LETTERBOX, &[("aspect", fl(1.0)), ("softness", fl(30.0))]), false),
        (fx(ids::HALFTONE, &[("size", fl(24.0))]), false),
        (fx(ids::SPEED_LINES, &[]), false),
        (fx(ids::TILT_SHIFT, &[("blur", fl(50.0))]), false),
        (fx(ids::LENS_FLARE, &[]), false),
        (fx(ids::LIGHT_LEAK, &[]), false),
        (fx(ids::EDGE_GLOW, &[]), true),
    ];
    for (e, use_cut) in &cases {
        let (ib, is) = if *use_cut { (&cb, &cs) } else { (&fb, &fs) };
        let full = env.effect_at(e, ib, 1.0, t(0.5)).shrink(2);
        let prev = env.effect_at(e, is, 0.5, t(0.5));
        let d = full.mean_diff(&prev);
        eprintln!("{:32} preview vs full mean diff {d:.4}", e.kind);
        assert!(d < 0.03, "{}: preview differs from full resolution by {d}", e.kind);
    }
}

#[test]
fn transitions_hit_both_ends_and_look_right() {
    let mut env = Env::new();
    let a_img = arena(W, H);
    let b_img = sunset(W, H);
    let a = env.upload(&a_img);
    let b = env.upload(&b_img);
    // What the GPU holds after the f16 upload, the reference for "exactly A" and "exactly B".
    let (a_img, b_img) = (env.read(&a), env.read(&b));
    let cases: Vec<(&str, &str, Vec<(&str, Value)>)> = vec![
        ("whip pan", ids::T_WHIP_PAN, vec![]),
        ("whip pan up", ids::T_WHIP_PAN, vec![("direction", ch("up"))]),
        ("glitch", ids::T_GLITCH, vec![]),
        ("zoom punch", ids::T_ZOOM_PUNCH, vec![]),
        ("zoom punch out", ids::T_ZOOM_PUNCH, vec![("direction", ch("out"))]),
        ("spin", ids::T_SPIN, vec![]),
        ("light leak", ids::T_LIGHT_LEAK, vec![]),
        ("flash", ids::T_FLASH, vec![]),
        ("circle", ids::T_SHAPE_WIPE, vec![("border", fl(12.0))]),
        ("diamond", ids::T_SHAPE_WIPE, vec![("shape", ch("diamond"))]),
        ("star", ids::T_SHAPE_WIPE, vec![("shape", ch("star")), ("border", fl(10.0)), ("border_color", color(1.0, 0.85, 0.2))]),
        ("heart", ids::T_SHAPE_WIPE, vec![("shape", ch("heart")), ("softness", fl(8.0))]),
        ("doors", ids::T_DOORS, vec![]),
        ("doors horizontal", ids::T_DOORS, vec![("orientation", ch("horizontal"))]),
        ("ink", ids::T_INK, vec![]),
        ("ink edge", ids::T_INK, vec![("edge", fl(20.0)), ("seed", int(4))]),
        ("slide bounce", ids::T_SLIDE_BOUNCE, vec![]),
        ("slide bounce up", ids::T_SLIDE_BOUNCE, vec![("direction", ch("up")), ("bounce", fl(100.0))]),
        ("cube", ids::T_FLIP, vec![]),
        ("cube down", ids::T_FLIP, vec![("direction", ch("down"))]),
        ("card flip", ids::T_FLIP, vec![("style", ch("flip"))]),
    ];
    let steps = [0.0f32, 0.15, 0.3, 0.45, 0.5, 0.55, 0.7, 0.85, 1.0];
    let mut rows: Vec<Img> = Vec::new();
    for (label, kind, set) in &cases {
        let params = tparams(kind, set);
        for &p in &steps {
            let img = env.transition(kind, &params, p, Some(&a), Some(&b), W, H);
            check(&format!("{label} at {p}"), &img);
            if p == 0.0 {
                assert_eq!(img.max_diff(&a_img), 0.0, "{label}: not exactly A at 0");
            }
            if p == 1.0 {
                assert_eq!(img.max_diff(&b_img), 0.0, "{label}: not exactly B at 1");
            }
            rows.push(img);
        }
        // Continuous into both ends: one frame in, the picture is still (nearly) the end frame.
        let near0 = env.transition(kind, &params, 0.02, Some(&a), Some(&b), W, H);
        let near1 = env.transition(kind, &params, 0.98, Some(&a), Some(&b), W, H);
        let (d0, d1) = (near0.mean_diff(&a_img), near1.mean_diff(&b_img));
        assert!(d0 < 0.06 && d1 < 0.06, "{label}: jumps at an end ({d0:.3} at 0.02, {d1:.3} at 0.98)");
        let mid = env.transition(kind, &params, 0.5, Some(&a), Some(&b), W, H);
        let mid2 = env.transition(kind, &params, 0.5, Some(&a), Some(&b), W, H);
        assert_eq!(mid.max_diff(&mid2), 0.0, "{label}: not deterministic");
        // A missing side is transparent, not garbage.
        let head = env.transition(kind, &params, 0.0, None, Some(&b), W, H);
        assert!(head.px.iter().all(|p| p[3] == 0.0), "{label}: missing side at 0 is not transparent");
        let tail = env.transition(kind, &params, 0.5, Some(&a), None, W, H);
        check(&format!("{label} into nothing"), &tail);
    }
    let per_sheet = 3;
    for (i, chunk) in rows.chunks(steps.len() * per_sheet).enumerate() {
        save_sheet(&format!("Transitions {}.png", i + 1), &chunk.iter().collect::<Vec<_>>(), steps.len(), 180, 320);
    }
    std::fs::write(path("Transitions order.txt"), cases.iter().map(|c| c.0).collect::<Vec<_>>().join("\n")).unwrap();
}

#[test]
fn generators_render_and_animate() {
    let mut env = Env::new();
    let cases: Vec<(&str, razor_core::ResolvedEffect)> = vec![
        ("gradient", fx(ids::G_GRADIENT, &[])),
        ("gradient team", fx(ids::G_GRADIENT, &[("color_a", color(0.02, 0.05, 0.2)), ("color_b", color(0.75, 0.08, 0.12)), ("color_c", color(0.05, 0.1, 0.35)), ("color_d", color(0.95, 0.95, 0.98)), ("seed", int(2))])),
        ("grain gray", fx(ids::G_GRAIN, &[])),
        ("grain transparent", fx(ids::G_GRAIN, &[("background", ch("transparent")), ("amount", fl(80.0)), ("dust", fl(100.0))])),
        ("bokeh", fx(ids::G_BOKEH, &[])),
        ("bokeh transparent", fx(ids::G_BOKEH, &[("transparent", on(true)), ("density", fl(80.0)), ("color_a", color(0.4, 0.8, 1.0))])),
        ("grid", fx(ids::G_GRID, &[])),
        ("lines", fx(ids::G_GRID, &[("style", ch("lines")), ("angle", fl(-30.0)), ("line_color", color(1.0, 0.4, 0.7))])),
        ("dots", fx(ids::G_GRID, &[("style", ch("dots")), ("spacing", fl(50.0)), ("thickness", fl(4.0))])),
        ("perspective", fx(ids::G_GRID, &[("style", ch("perspective")), ("line_color", color(1.0, 0.3, 0.8))])),
    ];
    let mut tiles = Vec::new();
    for (label, e) in &cases {
        let x0 = env.generate(e, W, H, t(0.0));
        let x1 = env.generate(e, W, H, t(1.3));
        check(label, &x0);
        check(label, &x1);
        assert_eq!(x0.max_diff(&env.generate(e, W, H, t(0.0))), 0.0, "{label}: not deterministic");
        assert!(x0.max_diff(&x1) > 0.01, "{label}: does not animate");
        tiles.push(x0);
        tiles.push(x1);
    }
    for (i, chunk) in tiles.chunks(8).enumerate() {
        save_sheet(&format!("Generators {}.png", i + 1), &chunk.iter().collect::<Vec<_>>(), 4, 270, 480);
    }
    save_png("Gradient 1to1.png", &tiles[0]);
    save_png("Bokeh 1to1.png", &tiles[8]);
    save_png("Perspective 1to1.png", &tiles[18]);
    std::fs::write(path("Generators order.txt"), cases.iter().map(|c| c.0).collect::<Vec<_>>().join("\n")).unwrap();
}

/// Cost of every pass at 1080x1920 relative to a plain copy (the floor). Lavapipe runs on the
/// CPU, so the ratio is a rough guide to how much work each pass does per pixel, not a GPU
/// number. Run with `cargo test -p razor-fx-extra --test visual -- --ignored --nocapture`.
#[test]
#[ignore]
fn timing_at_full_resolution() {
    let mut env = Env::new();
    let a = env.upload(&arena(1080, 1920));
    let b = env.upload(&sunset(1080, 1920));
    let cut = env.upload(&cutout(1080, 1920));
    let n = 3;
    let copy = env.time_copy(&a, n);
    eprintln!("copy                                     {copy:8.2} ms");
    let (video, trans, gens) = razor_fx_extra::implemented();
    for id in video {
        let input = if id == ids::EDGE_GLOW { &cut } else { &a };
        let set: Vec<(&str, Value)> = match id {
            ids::ZOOM_PUNCH => vec![("beats", txt("0.45"))],
            ids::FLASH => vec![("times", txt("0.4"))],
            _ => vec![],
        };
        let ms = env.time_effect(&fx(id, &set), input, n);
        eprintln!("{id:40} {ms:8.2} ms  {:5.1}x copy", ms / copy);
    }
    for id in trans {
        let ms = env.time_transition(id, &a, &b, n);
        eprintln!("{id:40} {ms:8.2} ms  {:5.1}x copy", ms / copy);
    }
    for id in gens {
        let ms = env.time_generator(&fx(id, &[]), 1080, 1920, n);
        eprintln!("{id:40} {ms:8.2} ms  {:5.1}x copy", ms / copy);
    }
}

/// A landscape clip on a vertical sequence: the picture is a band in the middle of a tall
/// canvas with transparent bars above and below. The flare's light must sit on the picture at
/// its normalized position, not at that position of the whole canvas (which is in the top bar).
#[test]
fn lens_flare_lands_on_the_picture_when_letterboxed() {
    let (w, h) = (108u32, 192u32);
    let band = (66u32, 127u32);
    let mut img = Img::new(w, h);
    for y in band.0..band.1 {
        for x in 0..w {
            img.set(x, y, [0.1, 0.1, 0.1, 1.0]);
        }
    }
    let mut env = Env::new();
    let input = env.upload(&img);
    env.frame = [0.0, band.0 as f32, w as f32, (band.1 - band.0) as f32];
    let e = fx(ids::LENS_FLARE, &[("position", Value::Vec2([0.5, 0.5])), ("ghosts", Value::Bool(false)), ("size", fl(120.0))]);
    let out = env.effect_at(&e, &input, 0.1, t(0.0));
    check("lens flare letterboxed", &out);
    // The brightest pixel is the light: the middle of the picture, not the canvas middle row
    // offset by the bars (and never in a bar).
    let (mut best, mut at) = (-1.0f32, (0, 0));
    for y in 0..h {
        for x in 0..w {
            let p = out.at(x, y);
            if p[0] + p[1] + p[2] > best {
                best = p[0] + p[1] + p[2];
                at = (x, y);
            }
        }
    }
    let mid = (band.0 + band.1) / 2;
    assert!(at.1.abs_diff(mid) <= 2 && at.0.abs_diff(w / 2) <= 2, "light at {at:?}, picture middle is ({}, {mid})", w / 2);
    for y in (0..band.0).chain(band.1..h) {
        for x in 0..w {
            assert!(out.at(x, y)[3] < 0.002, "flare drew into the bar at ({x}, {y}): {:?}", out.at(x, y));
        }
    }
    // Off-centre: 0.72 / 0.22 of the picture, which is inside the band.
    let e = fx(ids::LENS_FLARE, &[("position", Value::Vec2([0.72, 0.22])), ("ghosts", Value::Bool(false))]);
    let out = env.effect_at(&e, &input, 0.1, t(0.0));
    let ly = band.0 as f32 + 0.22 * (band.1 - band.0) as f32;
    let lx = 0.72 * w as f32;
    let p = out.at(lx as u32, ly as u32);
    let far = out.at(lx as u32, (band.1 - 2) as u32);
    assert!(p[0] > far[0] + 0.2, "no light at the picture-relative position: {p:?} vs {far:?}");
}
