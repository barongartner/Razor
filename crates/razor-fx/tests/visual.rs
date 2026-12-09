//! Renders every effect, transition and generator on the GPU, saves PNG contact sheets to
//! F:\Space\Razor\TestMedia\fx for a visual check, and checks the numbers that can be checked.
//!
//! Previews run at 540x960 with scale 0.5, so pixel parameters are exercised at preview scale.

mod harness;

use harness::*;
use razor_core::{Rgba, Time, Value};
use razor_fx::ids;

const W: u32 = 540;
const H: u32 = 960;

fn photo() -> Img {
    load_png("Source Photo.png").shrink(2)
}

fn testsrc() -> Img {
    load_png("Source Testsrc2.png").shrink(2)
}

fn cutout() -> Img {
    load_png("Source Cutout.png").shrink(2)
}

/// Fake green-screen shot: the photo inside an oval, on an unevenly lit green screen, with a
/// green fringe on the subject's edge.
fn green_screen() -> Img {
    let p = photo();
    let mut img = Img::new(W, H);
    for y in 0..H {
        for x in 0..W {
            let (fx, fy) = (x as f32 / W as f32, y as f32 / H as f32);
            // Screen: brighter top left, shadowed bottom right, a little sensor noise.
            let light = 1.0 - 0.45 * (fx * 0.6 + fy * 0.8);
            let n = (((x * 7919 + y * 104729) % 97) as f32 / 97.0 - 0.5) * 0.03;
            let screen = [0.12 * light + n, 0.72 * light + n, 0.28 * light + n];
            let d = ((fx - 0.5) / 0.32).powi(2) + ((fy - 0.55) / 0.36).powi(2);
            let inside = (1.0 - (d - 1.0) * 40.0).clamp(0.0, 1.0);
            let s = p.at(x, y);
            // Spill: green cast on the subject near the edge.
            let spill = ((d - 0.75) * 4.0).clamp(0.0, 1.0) * 0.35;
            let subj = [s[0] * (1.0 - spill), s[1] * (1.0 - spill) + spill * 0.75, s[2] * (1.0 - spill) + spill * 0.2];
            img.set(x, y, [0, 1, 2, 3].map(|k| if k == 3 { 1.0 } else { screen[k] * (1.0 - inside) + subj[k] * inside }));
        }
    }
    img
}

#[test]
fn effects_look_right() {
    std::fs::create_dir_all(DIR).unwrap();
    let mut env = Env::new();
    let photo_img = photo();
    let photo = env.upload(&photo_img);
    let s = 0.5;

    let blur = [
        photo_img.clone(),
        env.effect(&fx(ids::GAUSSIAN_BLUR, &[("radius", fl(40.0))]), &photo, s),
        env.effect(&fx(ids::GAUSSIAN_BLUR, &[("radius", fl(240.0))]), &photo, s),
        env.effect(&fx(ids::GAUSSIAN_BLUR, &[("radius", fl(120.0)), ("direction", ch("horizontal"))]), &photo, s),
        env.effect(&fx(ids::BOX_BLUR, &[("radius", fl(30.0)), ("iterations", Value::Int(1))]), &photo, s),
        env.effect(&fx(ids::BOX_BLUR, &[("radius", fl(30.0))]), &photo, s),
        env.effect(&fx(ids::DIRECTIONAL_BLUR, &[("length", fl(160.0))]), &photo, s),
        env.effect(&fx(ids::DIRECTIONAL_BLUR, &[("length", fl(500.0)), ("angle", fl(90.0))]), &photo, s),
    ];
    save_sheet("Sheet 1 Blurs.png", &blur.iter().collect::<Vec<_>>(), 4, 270, 480);

    let more = [
        env.effect(&fx(ids::RADIAL_BLUR, &[("amount", fl(25.0))]), &photo, s),
        env.effect(&fx(ids::RADIAL_BLUR, &[("type", ch("spin")), ("amount", fl(12.0))]), &photo, s),
        env.effect(&fx(ids::SHARPEN, &[("amount", fl(150.0))]), &photo, s),
        env.effect(&fx(ids::UNSHARP_MASK, &[("amount", fl(250.0)), ("radius", fl(6.0))]), &photo, s),
        env.effect(&fx(ids::GLOW, &[("threshold", fl(55.0)), ("radius", fl(120.0)), ("intensity", fl(150.0))]), &photo, s),
        env.effect(&fx(ids::MOSAIC, &[("size", fl(60.0))]), &photo, s),
        env.effect(&fx(ids::MOSAIC, &[("size", fl(60.0)), ("sharp_colors", on(false))]), &photo, s),
        env.effect(&fx(ids::POSTERIZE, &[("levels", Value::Int(4))]), &photo, s),
    ];
    save_sheet("Sheet 2 Stylize.png", &more.iter().collect::<Vec<_>>(), 4, 270, 480);

    let third = [
        env.effect(&fx(ids::FILM_GRAIN, &[("amount", fl(70.0))]), &photo, s),
        env.effect(&fx(ids::FILM_GRAIN, &[("amount", fl(80.0)), ("size", fl(4.0)), ("color", fl(100.0))]), &photo, s),
        env.effect(&fx(ids::INVERT, &[]), &photo, s),
        env.effect(&fx(ids::INVERT, &[("channel", ch("luma"))]), &photo, s),
        env.effect(&fx(ids::MIRROR, &[]), &photo, s),
        env.effect(&fx(ids::MIRROR, &[("angle", fl(90.0)), ("center", Value::Vec2([0.5, 0.4]))]), &photo, s),
        env.effect(&fx(ids::LENS_DISTORTION, &[("curvature", fl(70.0))]), &photo, s),
        env.effect(&fx(ids::LENS_DISTORTION, &[("curvature", fl(-80.0))]), &photo, s),
    ];
    save_sheet("Sheet 3 Grain Invert Distort.png", &third.iter().collect::<Vec<_>>(), 4, 270, 480);
    // Full-size crops to judge grain and sharpening at 1:1.
    save_png("Grain 1to1.png", &third[0]);
    save_png("Unsharp 1to1.png", &more[3]);

    let cut_img = cutout();
    let cut = env.upload(&cut_img);
    let alpha = [
        cut_img.clone(),
        env.effect(&fx(ids::DROP_SHADOW, &[]), &cut, s),
        env.effect(&fx(ids::DROP_SHADOW, &[("distance", fl(60.0)), ("softness", fl(50.0)), ("opacity", fl(85.0))]), &cut, s),
        env.effect(&fx(ids::DROP_SHADOW, &[("shadow_only", on(true)), ("color", Value::Color(Rgba::rgb(0.9, 0.1, 0.1))), ("opacity", fl(100.0))]), &cut, s),
        env.effect(&fx(ids::GLOW, &[("threshold", fl(20.0)), ("radius", fl(150.0)), ("color", Value::Color(Rgba::rgb(1.0, 0.6, 0.2)))]), &cut, s),
        env.effect(&fx(ids::GAUSSIAN_BLUR, &[("radius", fl(150.0)), ("repeat_edges", on(false))]), &photo, s),
        env.effect(&fx(ids::TRANSFORM, &[("scale", fl(55.0)), ("rotation", fl(25.0)), ("position", Value::Vec2([0.35, 0.4]))]), &photo, s),
        env.effect(
            &fx(ids::TRANSFORM, &[("crop_left", fl(20.0)), ("crop_bottom", fl(30.0)), ("flip_h", on(true)), ("scale_x", fl(80.0))]),
            &photo,
            s,
        ),
    ];
    save_sheet("Sheet 4 Alpha Transform.png", &alpha.iter().collect::<Vec<_>>(), 4, 270, 480);

    let gs_img = green_screen();
    let gs = env.upload(&gs_img);
    let key = Value::Color(Rgba::rgb(0.12, 0.62, 0.24));
    let keys = [
        gs_img.clone(),
        env.effect(&fx(ids::CHROMA_KEY, &[("key_color", key.clone())]), &gs, s),
        env.effect(&fx(ids::CHROMA_KEY, &[("key_color", key.clone()), ("view_matte", on(true))]), &gs, s),
        env.effect(&fx(ids::CHROMA_KEY, &[("key_color", key.clone()), ("choke", fl(12.0)), ("spill", fl(100.0))]), &gs, s),
        env.effect(&fx(ids::CHROMA_KEY, &[("key_color", key.clone()), ("spill", fl(0.0))]), &gs, s),
        env.effect(&fx(ids::LUMA_KEY, &[("threshold", fl(35.0))]), &photo, s),
        env.effect(&fx(ids::LUMA_KEY, &[("threshold", fl(35.0)), ("view_matte", on(true))]), &photo, s),
        env.effect(&fx(ids::LUMA_KEY, &[("threshold", fl(60.0)), ("invert", on(true))]), &photo, s),
    ];
    save_sheet("Sheet 5 Keying.png", &keys.iter().collect::<Vec<_>>(), 4, 270, 480);
    save_png("Chroma Key 1to1.png", &keys[1]);

    // Keying numbers: the lit and the shadowed screen go fully transparent, the subject's
    // center stays opaque.
    let k = &keys[1];
    for (x, y) in [(20, 20), (W - 20, H - 20), (W / 2, 30)] {
        assert!(k.at(x, y)[3] < 0.02, "screen at {x},{y} kept: {:?}", k.at(x, y));
    }
    assert!(k.at(W / 2, H * 55 / 100)[3] > 0.98, "subject keyed out");
}

#[test]
fn gaussian_width_matches_radius_at_every_size() {
    let mut env = Env::new();
    let (w, h) = (1920u32, 256u32);
    let mut edge = Img::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let v = if x >= w / 2 { 1.0 } else { 0.0 };
            edge.set(x, y, [v, v, v, 1.0]);
        }
    }
    let f = env.upload(&edge);
    for radius in [9.0f32, 30.0, 90.0, 300.0, 900.0] {
        let out = env.effect(&fx(ids::GAUSSIAN_BLUR, &[("radius", fl(radius as f64)), ("direction", ch("horizontal"))]), &f, 1.0);
        // Linear-light edge profile is the normal CDF; 15.87% to 84.13% spans two sigma.
        let lin: Vec<f32> = (0..w).map(|x| srgb_to_linear(out.at(x, h / 2)[0])).collect();
        let cross = |level: f32| {
            let i = lin.iter().position(|&v| v >= level).unwrap();
            let (a, b) = (lin[i - 1], lin[i]);
            (i - 1) as f32 + (level - a) / (b - a).max(1e-6)
        };
        let two_sigma = cross(0.8413) - cross(0.1587);
        let expected = 2.0 * radius / 3.0;
        let err = (two_sigma - expected).abs() / expected;
        eprintln!("radius {radius}: 2 sigma {two_sigma:.2} px, expected {expected:.2} ({:.1}% off)", err * 100.0);
        assert!(err < 0.03, "radius {radius}: measured 2 sigma {two_sigma}, expected {expected}");
        let mid = cross(0.5);
        assert!((mid - (w / 2) as f32 + 0.5).abs() < 0.03 * expected + 1.0, "radius {radius}: edge moved to {mid}");
    }
}

#[test]
fn identity_settings_leave_the_picture_alone() {
    let mut env = Env::new();
    let img = testsrc();
    let f = env.upload(&img);
    for (kind, set) in [
        (ids::TRANSFORM, vec![]),
        (ids::GAUSSIAN_BLUR, vec![("radius", fl(0.0))]),
        (ids::SHARPEN, vec![("amount", fl(0.0))]),
        (ids::LENS_DISTORTION, vec![("curvature", fl(0.0))]),
        (ids::INVERT, vec![("mix", fl(0.0))]),
        (ids::DIRECTIONAL_BLUR, vec![("length", fl(0.0))]),
        (ids::STABILIZE, vec![]),
    ] {
        let out = env.effect(&fx(kind, &set), &f, 0.5);
        let d = out.max_diff(&img);
        assert!(d < 0.004, "{kind} at identity changed the frame by {d}");
    }
    // Invert twice is the original.
    let inv = env.effect_frame(&fx(ids::INVERT, &[]), &f, 0.5, Time::ZERO);
    let back = env.effect(&fx(ids::INVERT, &[]), &inv, 0.5);
    assert!(back.mean_diff(&img) < 0.003);
}

#[test]
fn stabilize_applies_the_smoothed_path() {
    let mut env = Env::new();
    let img = testsrc();
    let f = env.upload(&img);
    // Camera drifts 40 px right over one second; analysis was done at 1080x1920.
    let path = path("Stabilize Test.json");
    std::fs::write(&path, r#"{"width": 1080, "height": 1920, "frames": [{"t": 0, "dx": 0, "dy": 0}, {"t": 1, "dx": 40, "dy": 0}]}"#).unwrap();
    let e = fx(
        ids::STABILIZE,
        &[("data", Value::Path(path.to_string_lossy().into_owned())), ("mode", ch("locked")), ("auto_zoom", on(false))],
    );
    // Locked holds the mean (20 px): at t = 1 the content gets pulled back 20 px, which is 10
    // px at this half-size frame.
    let out = env.effect_at(&e, &f, 0.5, Time::from_secs(1.0));
    let y = H / 2;
    let mut best = (f32::MAX, 0i32);
    for shift in -20i32..=20 {
        let mut err = 0.0;
        for x in 40..(W - 40) {
            let a = out.at(x, y);
            let b = img.at((x as i32 + shift) as u32, y);
            err += (0..3).map(|k| (a[k] - b[k]).abs()).sum::<f32>();
        }
        if err < best.0 {
            best = (err, shift);
        }
    }
    assert_eq!(best.1, 10, "content should come from 10 px to the right");
    // Auto zoom hides the edge: the left column is not transparent any more.
    let zoomed = env.effect_at(&fx(ids::STABILIZE, &[("data", Value::Path(path.to_string_lossy().into_owned())), ("mode", ch("locked"))]), &f, 0.5, Time::from_secs(1.0));
    assert!(out.at(W - 2, y)[3] < 0.5, "edge should be uncovered without auto zoom");
    assert!(zoomed.at(W - 2, y)[3] > 0.99, "auto zoom should cover the edge");
    save_sheet("Sheet 6 Stabilize.png", &[&img, &out, &zoomed], 3, 270, 480);
}

#[test]
fn transitions_look_right() {
    let mut env = Env::new();
    let a_img = photo();
    let b_img = testsrc();
    let a = env.upload(&a_img);
    let b = env.upload(&b_img);
    let all = [
        (ids::CROSS_DISSOLVE, vec![]),
        (ids::DIP_TO_BLACK, vec![]),
        (ids::DIP_TO_WHITE, vec![]),
        (ids::ADDITIVE_DISSOLVE, vec![]),
        (ids::FILM_DISSOLVE, vec![]),
        (ids::WIPE, vec![("angle", fl(30.0)), ("softness", fl(5.0))]),
        (ids::CLOCK_WIPE, vec![]),
        (ids::IRIS_ROUND, vec![("softness", fl(4.0))]),
        (ids::IRIS_BOX, vec![]),
        (ids::PUSH, vec![]),
        (ids::SLIDE, vec![("direction", ch("up"))]),
        (ids::ZOOM, vec![]),
        (ids::WHIP, vec![]),
        (ids::LUMA_FADE, vec![]),
        (ids::ZOOM, vec![("direction", ch("out"))]),
    ];
    let mut rows = Vec::new();
    for (kind, set) in &all {
        let p = tparams(kind, set);
        for prog in [0.25, 0.5, 0.75] {
            rows.push(env.transition(kind, &p, prog, Some(&a), Some(&b), W, H));
        }
        // The ends are exactly the two clips.
        let start = env.transition(kind, &p, 0.0, Some(&a), Some(&b), W, H);
        let end = env.transition(kind, &p, 1.0, Some(&a), Some(&b), W, H);
        assert!(start.mean_diff(&a_img) < 0.01, "{kind} at 0 is not the outgoing clip ({})", start.mean_diff(&a_img));
        assert!(end.mean_diff(&b_img) < 0.01, "{kind} at 1 is not the incoming clip ({})", end.mean_diff(&b_img));
    }
    for (i, chunk) in rows.chunks(12).enumerate() {
        save_sheet(&format!("Sheet T{} Transitions.png", i + 1), &chunk.iter().collect::<Vec<_>>(), 3, 180, 320);
    }

    // Missing sides fade from or to transparent.
    let red = env.upload(&flat(64, 64, [1.0, 0.0, 0.0, 1.0]));
    let p = tparams(ids::CROSS_DISSOLVE, &[]);
    let half_in = env.transition(ids::CROSS_DISSOLVE, &p, 0.5, None, Some(&red), 64, 64);
    let c = half_in.at(32, 32);
    assert!((c[0] - 0.5).abs() < 0.01 && (c[3] - 0.5).abs() < 0.01 && c[1].abs() < 0.01, "{c:?}");
    let pd = tparams(ids::DIP_TO_BLACK, &[]);
    let out_end = env.transition(ids::DIP_TO_BLACK, &pd, 1.0, Some(&red), None, 64, 64);
    assert!(out_end.at(5, 5)[3] < 0.01, "dip to black from a clip to nothing ends transparent");
    let mid = env.transition(ids::DIP_TO_BLACK, &pd, 0.5, Some(&red), None, 64, 64);
    assert!(mid.at(5, 5) == [0.0, 0.0, 0.0, 1.0], "{:?}", mid.at(5, 5));

    // Push at progress 0.5 (eased 0.5) moving left: right half of the frame is the left half
    // of the incoming clip.
    let pp = tparams(ids::PUSH, &[]);
    let push = env.transition(ids::PUSH, &pp, 0.5, Some(&a), Some(&b), W, H);
    let d = (0..3).map(|k| (push.at(W * 3 / 4, H / 2)[k] - b_img.at(W / 4, H / 2)[k]).abs()).sum::<f32>();
    assert!(d < 0.03, "push misplaced the incoming clip ({d})");
}

#[test]
fn generators_look_right() {
    let mut env = Env::new();
    let t0 = Time::ZERO;
    let gens = [
        env.generate(&fx(ids::SOLID, &[("color", Value::Color(Rgba::rgb(0.9, 0.3, 0.1)))]), W, H, t0),
        env.generate(&fx(ids::LINEAR_GRADIENT, &[("start_color", Value::Color(Rgba::rgb(0.95, 0.4, 0.1))), ("end_color", Value::Color(Rgba::rgb(0.1, 0.1, 0.5)))]), W, H, t0),
        env.generate(&fx(ids::RADIAL_GRADIENT, &[("radius", fl(70.0)), ("inner_color", Value::Color(Rgba::rgb(0.2, 0.8, 0.9)))]), W, H, t0),
        env.generate(&fx(ids::BARS, &[]), W, H, t0),
        env.generate(&fx(ids::BARS, &[("pattern", ch("full"))]), W, H, t0),
        env.generate(&fx(ids::NOISE, &[]), W, H, t0),
        env.generate(&fx(ids::NOISE, &[("scale", fl(120.0)), ("detail", Value::Int(5)), ("color", on(true))]), W, H, t0),
        env.generate(&fx(ids::CHECKERBOARD, &[]), W, H, t0),
        env.generate(&fx(ids::COUNTDOWN, &[]), W, H, Time::from_secs(0.3)),
        env.generate(&fx(ids::COUNTDOWN, &[]), W, H, Time::from_secs(4.65)),
        env.generate(&fx(ids::COUNTDOWN, &[("start", Value::Int(12))]), W, H, Time::from_secs(0.9)),
        env.generate(&fx(ids::COUNTDOWN, &[]), W, H, Time::from_secs(9.0)),
    ];
    save_sheet("Sheet G Generators.png", &gens.iter().collect::<Vec<_>>(), 4, 270, 480);
    save_png("Countdown.png", &gens[9]);

    let c = gens[0].at(10, 10);
    assert!((c[0] - 0.9).abs() < 0.002 && (c[1] - 0.3).abs() < 0.002 && c[3] == 1.0);
    // Bars match ffmpeg's smptebars on the top row (75% bars).
    let reference = load_png("Reference Smptebars.png").shrink(2);
    for i in 0..7 {
        let x = (i * 2 + 1) * W / 14;
        let (a, b) = (gens[3].at(x, H / 3), reference.at(x, H / 3));
        let d = (0..3).map(|k| (a[k] - b[k]).abs()).fold(0.0, f32::max);
        assert!(d < 0.03, "bar {i}: ours {a:?} ffmpeg {b:?}");
    }
    // Noise animates and has a sane spread.
    let n2 = env.generate(&fx(ids::NOISE, &[]), W, H, Time::from_secs(0.5));
    assert!(n2.mean_diff(&gens[5]) > 0.1, "noise doesn't animate");
    let mean = gens[5].px.iter().map(|p| p[0]).sum::<f32>() / gens[5].px.len() as f32;
    assert!((mean - 0.5).abs() < 0.02, "noise mean {mean}");
    // Countdown is black after it runs out.
    assert_eq!(gens[11].at(W / 2, H / 2), [0.0, 0.0, 0.0, 1.0]);
}

/// Per-effect GPU time at 1080x1920 (run with --ignored --nocapture).
#[test]
#[ignore]
fn timings_1080x1920() {
    let mut env = Env::new_timed();
    eprintln!("timing with {}", if env.has_timestamps() { "GPU timestamps (median)" } else { "wall clock (average)" });
    let photo = env.upload(&load_png("Source Photo.png"));
    let cut = env.upload(&load_png("Source Cutout.png"));
    let other = env.upload(&load_png("Source Testsrc2.png"));
    let n = 20;
    let mut report = String::new();
    let mut line = |name: &str, ms: f64| {
        let s = format!("{name:<44} {ms:7.2} ms{}\n", if ms > 4.0 { "  SLOW" } else { "" });
        eprint!("{s}");
        report.push_str(&s);
    };
    let path = harness::path("Stabilize Test.json");
    std::fs::write(&path, r#"[{"t": 0, "dx": 0, "dy": 0, "angle": 0}, {"t": 1, "dx": 40, "dy": -20, "angle": 2}]"#).unwrap();
    let cases: Vec<(&str, razor_core::ResolvedEffect)> = vec![
        ("Gaussian Blur r10", fx(ids::GAUSSIAN_BLUR, &[])),
        ("Gaussian Blur r100", fx(ids::GAUSSIAN_BLUR, &[("radius", fl(100.0))])),
        ("Gaussian Blur r500", fx(ids::GAUSSIAN_BLUR, &[("radius", fl(500.0))])),
        ("Fast Box Blur r10 x3", fx(ids::BOX_BLUR, &[])),
        ("Fast Box Blur r100 x3", fx(ids::BOX_BLUR, &[("radius", fl(100.0))])),
        ("Directional Blur 30", fx(ids::DIRECTIONAL_BLUR, &[])),
        ("Directional Blur 300", fx(ids::DIRECTIONAL_BLUR, &[("length", fl(300.0))])),
        ("Radial Blur zoom 20", fx(ids::RADIAL_BLUR, &[])),
        ("Radial Blur spin 15", fx(ids::RADIAL_BLUR, &[("type", ch("spin")), ("amount", fl(15.0))])),
        ("Sharpen", fx(ids::SHARPEN, &[])),
        ("Unsharp Mask", fx(ids::UNSHARP_MASK, &[])),
        ("Glow r40", fx(ids::GLOW, &[])),
        ("Glow r200", fx(ids::GLOW, &[("radius", fl(200.0))])),
        ("Film Grain", fx(ids::FILM_GRAIN, &[])),
        ("Film Grain size 4 color", fx(ids::FILM_GRAIN, &[("size", fl(4.0)), ("color", fl(100.0))])),
        ("Mosaic", fx(ids::MOSAIC, &[])),
        ("Mosaic average", fx(ids::MOSAIC, &[("sharp_colors", on(false))])),
        ("Posterize", fx(ids::POSTERIZE, &[])),
        ("Invert", fx(ids::INVERT, &[])),
        ("Mirror", fx(ids::MIRROR, &[])),
        ("Lens Distortion", fx(ids::LENS_DISTORTION, &[])),
        ("Transform (scale 50, rot 20)", fx(ids::TRANSFORM, &[("scale", fl(50.0)), ("rotation", fl(20.0))])),
        ("Transform (scale 150)", fx(ids::TRANSFORM, &[("scale", fl(150.0))])),
        ("Stabilize", fx(ids::STABILIZE, &[("data", Value::Path(path.to_string_lossy().into_owned()))])),
        ("Luma Key", fx(ids::LUMA_KEY, &[])),
        ("Chroma Key", fx(ids::CHROMA_KEY, &[])),
        ("Chroma Key choke 5", fx(ids::CHROMA_KEY, &[("choke", fl(5.0))])),
    ];
    let floor = env.time_copy(&photo, n);
    line("(plain texture copy, the floor)", floor);
    for (name, e) in &cases {
        let ms = env.time_effect(e, &photo, n);
        line(name, ms);
    }
    for (name, e) in [("Drop Shadow", fx(ids::DROP_SHADOW, &[])), ("Drop Shadow soft 100", fx(ids::DROP_SHADOW, &[("softness", fl(100.0))]))] {
        let ms = env.time_effect(&e, &cut, n);
        line(name, ms);
    }
    let (_, trans, gens) = razor_fx::implemented();
    for kind in trans {
        let ms = env.time_transition(kind, &photo, &other, n);
        line(kind, ms);
    }
    for kind in gens {
        let ms = env.time_generator(&fx(kind, &[]), 1080, 1920, n);
        line(kind, ms);
    }
    // Where the time goes inside the multi-pass effects.
    for (name, e) in cases.iter().filter(|(n, _)| ["Gaussian Blur r10", "Gaussian Blur r100", "Glow r40", "Unsharp Mask", "Chroma Key choke 5"].contains(n)) {
        let draws = env.profile_effect(e, &photo);
        let s = format!("  {name}: {}\n", draws.iter().map(|(p, ms)| format!("{p} {ms:.2}")).collect::<Vec<_>>().join(", "));
        eprint!("{s}");
        report.push_str(&s);
    }
    for kind in [ids::ZOOM, ids::WHIP] {
        let draws = env.profile_transition(kind, &photo, &other);
        let s = format!("  {kind}: {}\n", draws.iter().map(|(p, ms)| format!("{p} {ms:.2}")).collect::<Vec<_>>().join(", "));
        eprint!("{s}");
        report.push_str(&s);
    }
    let info = format!("GPU: {} ({:?})\n", env.gpu.adapter_info.name, env.gpu.adapter_info.backend);
    std::fs::write(harness::path("Timings 1080x1920.txt"), info + &report).unwrap();
}
