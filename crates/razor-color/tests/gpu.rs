//! GPU tests: identity grades, every tool rendered to PNG contact sheets under
//! F:\Space\Razor\TestMedia\color (look at them), LUT and look agreement, stats GPU vs CPU,
//! match and auto doing their job, scopes, and timings. Skips (passes) when no GPU opens.

use razor_color::util::{read_frame, upload};
use razor_color::*;
use razor_core::{Curve, EffectId, Rate, ResolvedEffect, Rgba, Time, Value, registry};
use razor_gpu::{Frame, Gpu, PassCtx, TexturePool, VideoPass, wgpu};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Instant;

const MEDIA: &str = r"F:\Space\Razor\TestMedia\color";

fn gpu() -> Option<&'static Gpu> {
    static G: OnceLock<Option<Gpu>> = OnceLock::new();
    // RAZOR_GPU=dx12 or vulkan picks the backend (default: wgpu's choice).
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

fn all_passes() -> &'static [Box<dyn VideoPass>] {
    static P: OnceLock<Vec<Box<dyn VideoPass>>> = OnceLock::new();
    P.get_or_init(|| passes(gpu().unwrap()))
}

#[derive(Clone)]
struct Img {
    w: u32,
    h: u32,
    px: Vec<[f32; 4]>,
}

fn media(name: &str) -> PathBuf {
    PathBuf::from(MEDIA).join(name)
}

fn load_png(name: &str) -> Img {
    let f = std::fs::File::open(media(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    let mut dec = png::Decoder::new(std::io::BufReader::new(f));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().unwrap();
    let mut buf = vec![0; r.output_buffer_size().unwrap()];
    let info = r.next_frame(&mut buf).unwrap();
    let ch = info.color_type.samples();
    let px = buf[..info.buffer_size()]
        .chunks_exact(ch)
        .map(|p| {
            let v = |i: usize| p[i] as f32 / 255.0;
            match ch {
                1 | 2 => [v(0), v(0), v(0), 1.0],
                3 => [v(0), v(1), v(2), 1.0],
                _ => [v(0), v(1), v(2), v(3)],
            }
        })
        .collect();
    Img { w: info.width, h: info.height, px }
}

fn save_png(name: &str, w: u32, h: u32, px: &[[f32; 4]]) {
    let path = media(name);
    let f = std::fs::File::create(&path).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let data: Vec<u8> = px.iter().flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
    enc.write_header().unwrap().write_image_data(&data).unwrap();
}

fn save_rgba8(name: &str, w: u32, h: u32, data: &[u8]) {
    let f = std::fs::File::create(media(name)).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(data).unwrap();
}

/// Gray ramp, a full-saturation hue sweep, a half-saturation hue sweep, and a dark hue sweep.
fn gradient(w: u32, h: u32) -> Img {
    let mut px = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let t = x as f32 / (w - 1) as f32;
            let band = y * 4 / h;
            let hue = |s: f32, v: f32| {
                let k = |n: f32| {
                    let k = (n + t * 6.0) % 6.0;
                    v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)
                };
                [k(5.0), k(3.0), k(1.0), 1.0]
            };
            px.push(match band {
                0 => [t, t, t, 1.0],
                1 => hue(1.0, 1.0),
                2 => hue(0.5, 0.9),
                _ => hue(0.8, 0.35),
            });
        }
    }
    Img { w, h, px }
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

fn curve(points: &[[f64; 2]], periodic: bool) -> Value {
    Value::Curve(Curve { points: points.to_vec(), periodic })
}

fn pass_for(kind: &str) -> &'static dyn VideoPass {
    all_passes().iter().find(|p| p.kinds().contains(&kind)).unwrap_or_else(|| panic!("no pass for {kind}")).as_ref()
}

fn apply_to_frame(g: &Gpu, e: &ResolvedEffect, input: &Frame) -> Frame {
    let output = Frame::new(g, input.width, input.height, "test out");
    let mut enc = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("test") });
    let mut pool = TexturePool::default();
    {
        let mut ctx = PassCtx {
            gpu: g,
            encoder: &mut enc,
            width: input.width,
            height: input.height,
            scale: 1.0,
            local: Time::ZERO,
            rate: Rate::FPS_30,
            pool: &mut pool,
            frame: [0.0; 4],
        };
        pass_for(&e.kind).apply(&mut ctx, e, input, &output).unwrap();
    }
    g.queue.submit([enc.finish()]);
    output
}

fn run(g: &Gpu, e: &ResolvedEffect, img: &Img) -> Img {
    let input = upload(g, img.w, img.h, &img.px);
    let out = apply_to_frame(g, e, &input);
    Img { w: img.w, h: img.h, px: read_frame(g, &out) }
}

/// What the GPU actually holds for `img` (half-float rounding).
fn uploaded(g: &Gpu, img: &Img) -> Img {
    let f = upload(g, img.w, img.h, &img.px);
    Img { w: img.w, h: img.h, px: read_frame(g, &f) }
}

fn max_err(a: &Img, b: &Img) -> f32 {
    a.px.iter().zip(&b.px).map(|(p, q)| (0..4).map(|k| (p[k] - q[k]).abs()).fold(0.0, f32::max)).fold(0.0, f32::max)
}

/// Box-downscales by an integer factor.
fn shrink(img: &Img, k: u32) -> Img {
    let (w, h) = (img.w / k, img.h / k);
    let mut px = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f32; 4];
            for dy in 0..k {
                for dx in 0..k {
                    let p = img.px[((y * k + dy) * img.w + x * k + dx) as usize];
                    for c in 0..4 {
                        acc[c] += p[c].clamp(0.0, 1.0);
                    }
                }
            }
            px.push(acc.map(|v| v / (k * k) as f32));
        }
    }
    Img { w, h, px }
}

/// Tiles left to right, top to bottom, `cols` per row, with a 4 px dark gutter.
fn sheet(name: &str, tiles: &[Img], cols: usize) {
    let (tw, th) = (tiles[0].w, tiles[0].h);
    let rows = tiles.len().div_ceil(cols);
    let gut = 4;
    let (w, h) = (cols as u32 * (tw + gut) + gut, rows as u32 * (th + gut) + gut);
    let mut px = vec![[0.08, 0.08, 0.09, 1.0]; (w * h) as usize];
    for (i, t) in tiles.iter().enumerate() {
        let (ox, oy) = (gut + (i % cols) as u32 * (tw + gut), gut + (i / cols) as u32 * (th + gut));
        for y in 0..t.h.min(th) {
            for x in 0..t.w.min(tw) {
                px[((oy + y) * w + ox + x) as usize] = t.px[(y * t.w + x) as usize];
            }
        }
    }
    save_png(name, w, h, &px);
    eprintln!("wrote {}", media(name).display());
}

fn sheet_of(g: &Gpu, name: &str, img: &Img, grades: &[ResolvedEffect], cols: usize, k: u32) {
    let mut tiles = vec![shrink(img, k)];
    for e in grades {
        tiles.push(shrink(&run(g, e, img), k));
    }
    sheet(name, &tiles, cols);
}

fn wheel(deg: f64, r: f64) -> Value {
    let a = deg.to_radians();
    Value::Vec2([a.cos() * r, a.sin() * r])
}

#[test]
fn identity_grades_are_identity() {
    let Some(g) = gpu() else { return };
    let imgs = [load_png("bars.png"), gradient(960, 256), load_png("hockey.png")];
    let dir = std::env::temp_dir().join("razor-color-identity");
    std::fs::create_dir_all(&dir).unwrap();
    let mut luts = Vec::new();
    for n in [2usize, 17, 33, 65] {
        let p = dir.join(format!("identity {n}.cube"));
        std::fs::write(&p, CubeLut::identity_3d(n).to_cube_string()).unwrap();
        luts.push(p);
    }
    let one_d = dir.join("identity 1d.cube");
    let mut t = String::from("LUT_1D_SIZE 1024\n");
    for i in 0..1024 {
        let v = i as f32 / 1023.0;
        t += &format!("{v} {v} {v}\n");
    }
    std::fs::write(&one_d, t).unwrap();
    luts.push(one_d);

    let near = 1e-6;
    let mut cases: Vec<(String, ResolvedEffect)> = Vec::new();
    for kind in KINDS {
        let defaults = effect(kind, &[]);
        // bw and tint at their defaults are real grades (black and white, duotone), not identity.
        if *kind != "razor.color.bw" && *kind != "razor.color.tint" {
            cases.push((format!("{kind} defaults"), defaults));
        }
    }
    // Settings that force each shader to run but should change nothing.
    let forced = [
        ("razor.color.basic", vec![("exposure", f(near))]),
        ("razor.color.basic", vec![("temperature", f(1e-4)), ("tint", f(1e-4))]),
        ("razor.color.wheels", vec![("lift_luma", f(near))]),
        ("razor.color.curves", vec![("master", curve(&[[0.0, 0.0], [0.5, 0.50001], [1.0, 1.0]], false))]),
        ("razor.color.hue_curves", vec![("hue_sat", curve(&[[0.0, 0.5], [0.3, 0.50001], [1.0, 0.5]], true))]),
        ("razor.color.creative", vec![("vibrance", f(1e-4))]),
        ("razor.color.creative", vec![("shadow_tint", Value::Vec2([1e-5, 0.0]))]),
        ("razor.color.qualifier", vec![("exposure", f(near))]),
        ("razor.color.vignette", vec![("amount", f(near))]),
        ("razor.color.bw", vec![("amount", f(near))]),
        ("razor.color.tint", vec![("amount", f(near))]),
        ("razor.color.match", vec![("ref_l", f(0.5 + 2e-6))]),
        ("razor.color.auto", vec![("gamma", f(1.000001))]),
    ];
    for (kind, params) in forced {
        let name = format!("{kind} {:?}", params.iter().map(|p| p.0).collect::<Vec<_>>());
        cases.push((name, effect(kind, &params)));
    }
    for p in &luts {
        cases.push((format!("lut {}", p.display()), effect("razor.color.lut", &[("file", Value::Path(p.display().to_string()))])));
    }
    let mut worst = 0.0f32;
    for img in &imgs {
        let base = uploaded(g, img);
        for (name, e) in &cases {
            let out = run(g, e, img);
            let err = max_err(&out, &base);
            worst = worst.max(err);
            assert!(err < 1.0 / 255.0, "{name}: max error {err} ({} x {})", img.w, img.h);
        }
    }
    eprintln!("identity: {} cases x {} images, worst error {worst} (limit {})", cases.len(), imgs.len(), 1.0 / 255.0);
}

#[test]
fn basic_and_wheels_sheets() {
    let Some(g) = gpu() else { return };
    let hockey = load_png("hockey.png");
    let b = |p: &[(&str, Value)]| effect("razor.color.basic", p);
    // Tiles: original, exposure +1, exposure -1, contrast +60, highlights -80 shadows +80,
    // whites +60 blacks -60, temperature +60, temperature -60, tint +60, saturation 0,
    // saturation 180, vibrance +100.
    let grades = [
        b(&[("exposure", f(1.0))]),
        b(&[("exposure", f(-1.0))]),
        b(&[("contrast", f(60.0))]),
        b(&[("highlights", f(-80.0)), ("shadows", f(80.0))]),
        b(&[("whites", f(60.0)), ("blacks", f(-60.0))]),
        b(&[("temperature", f(60.0))]),
        b(&[("temperature", f(-60.0))]),
        b(&[("tint", f(60.0))]),
        b(&[("saturation", f(0.0))]),
        b(&[("saturation", f(180.0))]),
        b(&[("vibrance", f(100.0))]),
    ];
    sheet_of(g, "Sheet Basic.png", &hockey, &grades, 4, 3);
    // Numeric: +1 stop doubles linear light of a mid gray.
    let gray = Img { w: 4, h: 4, px: vec![[0.4, 0.4, 0.4, 1.0]; 16] };
    let out = run(g, &b(&[("exposure", f(1.0))]), &gray);
    let lin = |v: f32| razor_color::math::srgb_to_linear(v);
    assert!((lin(out.px[0][0]) / lin(0.4) - 2.0).abs() < 0.01, "{:?}", out.px[0]);
    // Contrast keeps middle gray (linear 0.18) put.
    let mid = razor_color::math::linear_to_srgb(0.18);
    let mg = Img { w: 4, h: 4, px: vec![[mid, mid, mid, 1.0]; 16] };
    let out = run(g, &b(&[("contrast", f(80.0))]), &mg);
    assert!((out.px[0][0] - mid).abs() < 0.003, "{} vs {mid}", out.px[0][0]);
    // Temperature + warms a gray.
    let out = run(g, &b(&[("temperature", f(50.0))]), &gray);
    assert!(out.px[0][0] > out.px[0][2] + 0.02, "{:?}", out.px[0]);

    let w = |p: &[(&str, Value)]| effect("razor.color.wheels", p);
    // Tiles: original, lift toward blue, gamma toward orange, gain toward red, offset toward teal,
    // lift luma +0.15, gamma luma -0.3, gain luma +0.5, saturation 50.
    let grades = [
        w(&[("lift", wheel(355.0, 0.6))]),
        w(&[("gamma", wheel(140.0, 0.5))]),
        w(&[("gain", wheel(103.0, 0.5))]),
        w(&[("offset", wheel(290.0, 0.7))]),
        w(&[("lift_luma", f(0.15))]),
        w(&[("gamma_luma", f(-0.3))]),
        w(&[("gain_luma", f(0.5))]),
        w(&[("saturation", f(50.0))]),
    ];
    sheet_of(g, "Sheet Wheels.png", &hockey, &grades, 3, 3);
    // Lift moves black, not white; gain moves white, not black.
    let bw = Img { w: 2, h: 1, px: vec![[0.0, 0.0, 0.0, 1.0], [1.0, 1.0, 1.0, 1.0]] };
    let out = run(g, &w(&[("lift_luma", f(0.2))]), &bw);
    assert!(out.px[0][0] > 0.05 && (out.px[1][0] - 1.0).abs() < 0.003, "{:?}", out.px);
    let out = run(g, &w(&[("gain_luma", f(-0.5))]), &bw);
    assert!(out.px[0][0].abs() < 0.003 && out.px[1][0] < 0.8, "{:?}", out.px);
    let out = run(g, &w(&[("gamma_luma", f(0.3))]), &bw);
    assert!(out.px[0][0].abs() < 0.003 && (out.px[1][0] - 1.0).abs() < 0.003);
}

#[test]
fn curves_sheets() {
    let Some(g) = gpu() else { return };
    let hockey = load_png("hockey.png");
    let grad = gradient(960, 320);
    let c = |p: &[(&str, Value)]| effect("razor.color.curves", p);
    let s_curve = curve(&[[0.0, 0.0], [0.25, 0.18], [0.75, 0.84], [1.0, 1.0]], false);
    // Tiles: original, S curve, red up, blue down, inverted master.
    let grades = [
        c(&[("master", s_curve.clone())]),
        c(&[("red", curve(&[[0.0, 0.0], [0.5, 0.62], [1.0, 1.0]], false))]),
        c(&[("blue", curve(&[[0.0, 0.0], [0.5, 0.38], [1.0, 1.0]], false))]),
        c(&[("master", curve(&[[0.0, 1.0], [1.0, 0.0]], false))]),
    ];
    sheet_of(g, "Sheet Curves.png", &hockey, &grades, 5, 3);
    // Numeric: the GPU result matches evaluating the curve directly.
    let e = c(&[("master", s_curve)]);
    let out = run(g, &e, &grad);
    let cv = Curve { points: vec![[0.0, 0.0], [0.25, 0.18], [0.75, 0.84], [1.0, 1.0]], periodic: false };
    let base = uploaded(g, &grad);
    for x in (0..960).step_by(37) {
        let v = base.px[x][0];
        let want = cv.eval(v as f64) as f32;
        assert!((out.px[x][0] - want).abs() < 1.0 / 255.0, "x {x}: {} vs {want}", out.px[x][0]);
    }

    let h = |p: &[(&str, Value)]| effect("razor.color.hue_curves", p);
    // Tiles: original, greens desaturated (hue vs sat), oranges turned toward red (hue vs hue),
    // blues darkened (hue vs luma), shadows desaturated (luma vs sat), muted colors boosted
    // (sat vs sat).
    let grades = [
        h(&[("hue_sat", curve(&[[0.0, 0.5], [0.2, 0.5], [0.333, 0.0], [0.45, 0.5], [1.0, 0.5]], true))]),
        h(&[("hue_hue", curve(&[[0.0, 0.5], [0.02, 0.5], [0.083, 0.44], [0.16, 0.5], [1.0, 0.5]], true))]),
        h(&[("hue_luma", curve(&[[0.0, 0.5], [0.55, 0.5], [0.667, 0.2], [0.78, 0.5], [1.0, 0.5]], true))]),
        h(&[("luma_sat", curve(&[[0.0, 0.0], [0.45, 0.5], [1.0, 0.5]], false))]),
        h(&[("sat_sat", curve(&[[0.0, 1.0], [0.5, 0.5], [1.0, 0.5]], false))]),
    ];
    sheet_of(g, "Sheet Hue Curves Gradient.png", &grad, &grades, 2, 2);
    sheet_of(g, "Sheet Hue Curves Hockey.png", &hockey, &grades, 3, 3);
    // Numeric: hue vs sat at green drives pure green to gray, leaves red alone.
    let px = Img { w: 2, h: 1, px: vec![[0.0, 0.8, 0.0, 1.0], [0.8, 0.0, 0.0, 1.0]] };
    let out = run(g, &grades[0], &px);
    let sat = |p: [f32; 4]| razor_color::math::hsv_sat([p[0], p[1], p[2]]);
    assert!(sat(out.px[0]) < 0.05, "green killed {:?}", out.px[0]);
    assert!(sat(out.px[1]) > 0.95, "red kept {:?}", out.px[1]);
}

#[test]
fn lut_matches_cpu_and_looks() {
    let Some(g) = gpu() else { return };
    let hockey = load_png("hockey.png");
    let dir = std::env::temp_dir().join("razor-color-looks");
    std::fs::create_dir_all(&dir).unwrap();
    let mut tiles = vec![shrink(&hockey, 3)];
    let base = uploaded(g, &hockey);
    for name in looks::LOOK_NAMES {
        let cube = looks::look_cube(name).unwrap();
        let path = dir.join(format!("{name}.cube"));
        std::fs::write(&path, cube.to_cube_string()).unwrap();
        // The .cube file through the LUT pass matches the built-in look in the creative pass...
        let via_lut = run(g, &effect("razor.color.lut", &[("file", Value::Path(path.display().to_string()))]), &hockey);
        let via_look = run(g, &effect("razor.color.creative", &[("look", Value::Choice(name.to_string()))]), &hockey);
        let err = max_err(&via_lut, &via_look);
        assert!(err < 1.5 / 255.0, "{name}: lut vs look {err}");
        // ...and both match the CPU trilinear reference.
        let mut worst = 0.0f32;
        for (i, p) in base.px.iter().enumerate().step_by(97) {
            let want = cube.apply([p[0], p[1], p[2]]);
            for k in 0..3 {
                worst = worst.max((via_lut.px[i][k] - want[k]).abs());
            }
        }
        assert!(worst < 2.0 / 255.0, "{name}: GPU vs CPU trilinear {worst}");
        // Intensity 50 lands halfway.
        let half = run(g, &effect("razor.color.lut", &[("file", Value::Path(path.display().to_string())), ("intensity", f(50.0))]), &hockey);
        let i = 640 * 300 + 480;
        let mid = (base.px[i][0] + via_lut.px[i][0]) * 0.5;
        assert!((half.px[i][0] - mid).abs() < 1.5 / 255.0);
        tiles.push(shrink(&via_look, 3));
    }
    // Tiles: original, teal_orange, faded_film, warm, cool, mono_contrast, bleach_bypass.
    sheet("Sheet Looks.png", &tiles, 4);
    // A missing LUT shows the clip unchanged instead of failing.
    let out = run(g, &effect("razor.color.lut", &[("file", Value::Path(r"F:\nope\missing.cube".into()))]), &hockey);
    assert!(max_err(&out, &base) == 0.0);

    let cr = |p: &[(&str, Value)]| effect("razor.color.creative", p);
    // Tiles: original, faded film 60, sharpen 80, split tone (teal shadows, orange highlights),
    // vibrance +80, teal_orange at 50% with faded film 30.
    let grades = [
        cr(&[("faded_film", f(60.0))]),
        cr(&[("sharpen", f(80.0))]),
        cr(&[("shadow_tint", wheel(290.0, 0.5)), ("highlight_tint", wheel(140.0, 0.5))]),
        cr(&[("vibrance", f(80.0))]),
        cr(&[("look", Value::Choice("teal_orange".into())), ("intensity", f(50.0)), ("faded_film", f(30.0))]),
    ];
    sheet_of(g, "Sheet Creative.png", &hockey, &grades, 3, 3);
}

#[test]
fn qualifier_vignette_bw_tint_sheets() {
    let Some(g) = gpu() else { return };
    let hockey = load_png("hockey.png");
    let portrait = load_png("portrait.png");
    let q = |p: &[(&str, Value)]| effect("razor.color.qualifier", p);
    let orange = [("hue_center", f(22.0)), ("hue_width", f(24.0)), ("hue_soft", f(12.0)), ("sat_center", f(70.0)), ("sat_width", f(60.0))];
    let with = |extra: &[(&str, Value)]| {
        let mut v: Vec<(&str, Value)> = orange.to_vec();
        v.extend_from_slice(extra);
        q(&v)
    };
    // Tiles: original, matte of the orange jerseys, everything but orange in black and white,
    // orange turned blue, orange brightened +1 stop.
    let grades = [
        with(&[("show_matte", Value::Bool(true))]),
        with(&[("invert", Value::Bool(true)), ("saturation", f(0.0))]),
        with(&[("hue_shift", f(180.0))]),
        with(&[("exposure", f(1.0)), ("matte_blur", f(4.0))]),
    ];
    sheet_of(g, "Sheet Qualifier.png", &hockey, &grades, 5, 3);
    // Skin on the portrait: default qualifier settings select skin tones.
    let skin = [q(&[("show_matte", Value::Bool(true))]), q(&[("saturation", f(150.0)), ("exposure", f(0.3))])];
    sheet_of(g, "Sheet Qualifier Skin.png", &portrait, &skin, 3, 2);
    // Numeric: an orange pixel is selected, a blue one is not.
    let px = Img { w: 2, h: 1, px: vec![[0.9, 0.45, 0.1, 1.0], [0.1, 0.3, 0.9, 1.0]] };
    let out = run(g, &with(&[("show_matte", Value::Bool(true)), ("matte_blur", f(0.0))]), &px);
    assert!(out.px[0][0] > 0.9 && out.px[1][0] < 0.05, "{:?}", out.px);

    let v = |p: &[(&str, Value)]| effect("razor.color.vignette", p);
    // Tiles: original, -50, +50, round -70, rectangle -70 feather 20.
    let grades = [
        v(&[("amount", f(-50.0))]),
        v(&[("amount", f(50.0))]),
        v(&[("amount", f(-70.0)), ("roundness", f(100.0))]),
        v(&[("amount", f(-70.0)), ("roundness", f(-100.0)), ("feather", f(20.0))]),
    ];
    sheet_of(g, "Sheet Vignette.png", &hockey, &grades, 5, 3);
    let flat = Img { w: 64, h: 36, px: vec![[0.6, 0.6, 0.6, 1.0]; 64 * 36] };
    let out = run(g, &v(&[("amount", f(-60.0))]), &flat);
    let (center, corner) = (out.px[18 * 64 + 32][0], out.px[0][0]);
    assert!((center - 0.6).abs() < 0.01 && corner < 0.45, "center {center} corner {corner}");

    // Tiles: original, B&W default, red filter, blue filter, tint default, navy-to-orange duotone.
    let grades = [
        effect("razor.color.bw", &[]),
        effect("razor.color.bw", &[("red", f(90.0)), ("green", f(20.0)), ("blue", f(-10.0))]),
        effect("razor.color.bw", &[("red", f(0.0)), ("green", f(30.0)), ("blue", f(70.0))]),
        effect("razor.color.tint", &[]),
        effect("razor.color.tint", &[("map_black", Value::Color(Rgba::hex("#0b1a3a").unwrap())), ("map_white", Value::Color(Rgba::hex("#ffb060").unwrap()))]),
    ];
    sheet_of(g, "Sheet BW Tint.png", &hockey, &grades, 3, 3);
    let out = run(g, &grades[0], &px);
    for p in &out.px {
        assert!((p[0] - p[1]).abs() < 1e-3 && (p[1] - p[2]).abs() < 1e-3, "gray {p:?}");
    }
}

#[test]
fn match_and_auto_do_their_job() {
    let Some(g) = gpu() else { return };
    let hockey = load_png("hockey.png");
    let reference = load_png("reference.png");
    let src = frame_stats(g, &upload(g, hockey.w, hockey.h, &hockey.px));
    let rf = frame_stats(g, &upload(g, reference.w, reference.h, &reference.px));
    let mut p: Vec<(&str, Value)> = match_params(&src, &rf);
    let e = effect("razor.color.match", &p);
    let matched = run(g, &e, &hockey);
    let after = frame_stats(g, &upload(g, matched.w, matched.h, &matched.px));
    let dist = |a: &ColorStats| (0..3).map(|k| (a.lab_mean[k] - rf.lab_mean[k]).powi(2)).sum::<f32>().sqrt();
    eprintln!("match: source {:?}/{:?}, reference {:?}/{:?}, matched {:?}/{:?}", src.lab_mean, src.lab_std, rf.lab_mean, rf.lab_std, after.lab_mean, after.lab_std);
    assert!(dist(&after) < dist(&src) * 0.3, "matched mean {} vs source {}", dist(&after), dist(&src));
    for k in 0..3 {
        let want = rf.lab_std[k];
        assert!((after.lab_std[k] - want).abs() < (src.lab_std[k] - want).abs() + 0.01, "std {k}");
    }
    p.push(("match_luma", Value::Bool(false)));
    let color_only = run(g, &effect("razor.color.match", &p), &hockey);
    let ref_small = Img { w: reference.w, h: reference.h, px: reference.px.clone() };
    // Tiles (each scaled to 240 tall): hockey, reference, matched, matched color only.
    let fit = |i: &Img, k: u32| shrink(i, k);
    sheet("Sheet Match.png", &[fit(&hockey, 4), fit(&ref_small, 2), fit(&matched, 4), fit(&color_only, 4)], 4);

    // Auto: wreck the photo (cool cast, flat, dark), then auto-correct it.
    let wrecked = run(g, &effect("razor.color.basic", &[("temperature", f(-45.0)), ("tint", f(-20.0)), ("contrast", f(-55.0)), ("exposure", f(-0.6))]), &hockey);
    let ws = frame_stats(g, &upload(g, wrecked.w, wrecked.h, &wrecked.px));
    let ap = auto_params(&ws);
    eprintln!("auto params: {ap:?}");
    let fixed = run(g, &effect("razor.color.auto", &ap), &wrecked);
    let fs = frame_stats(g, &upload(g, fixed.w, fixed.h, &fixed.px));
    let cast = |s: &ColorStats| {
        let n = s.neutral_mean;
        let y = razor_color::math::luma(n).max(1e-6);
        ((n[0] - n[2]) / y).abs() + ((n[1] - y) / y).abs()
    };
    eprintln!("auto: cast {} -> {}, luma range {}..{} -> {}..{}", cast(&ws), cast(&fs), ws.percentile(3, 0.005), ws.percentile(3, 0.995), fs.percentile(3, 0.005), fs.percentile(3, 0.995));
    assert!(cast(&fs) < cast(&ws) * 0.5, "cast {} -> {}", cast(&ws), cast(&fs));
    let range = |s: &ColorStats| s.percentile(3, 0.995) - s.percentile(3, 0.005);
    assert!(range(&fs) > range(&ws) + 0.1, "range {} -> {}", range(&ws), range(&fs));
    // Auto on the original stays gentle.
    let orig_auto = run(g, &effect("razor.color.auto", &auto_params(&src)), &hockey);
    // Tiles: original, wrecked, auto-fixed, auto on the original.
    sheet("Sheet Auto.png", &[shrink(&hockey, 3), shrink(&wrecked, 3), shrink(&fixed, 3), shrink(&orig_auto, 3)], 4);
}

#[test]
fn stats_gpu_matches_cpu() {
    let Some(g) = gpu() else { return };
    for name in ["hockey.png", "bars.png", "portrait.png"] {
        let img = load_png(name);
        let frame = upload(g, img.w, img.h, &img.px);
        let gpu_s = frame_stats(g, &frame);
        let cpu_s = ColorStats::from_pixels(&read_frame(g, &frame));
        assert_eq!(gpu_s.pixels, cpu_s.pixels);
        for k in 0..3 {
            assert!((gpu_s.lab_mean[k] - cpu_s.lab_mean[k]).abs() < 1e-4, "{name} mean {k}");
            assert!((gpu_s.lab_std[k] - cpu_s.lab_std[k]).abs() < 1e-4, "{name} std {k}");
            assert!((gpu_s.linear_mean[k] - cpu_s.linear_mean[k]).abs() < 1e-4, "{name} linear {k}");
        }
        assert!((gpu_s.neutral_fraction - cpu_s.neutral_fraction).abs() < 1e-3, "{name} neutral");
        let diff: u64 = gpu_s.histogram.iter().zip(&cpu_s.histogram).map(|(a, b)| (*a as i64 - *b as i64).unsigned_abs()).sum();
        assert!(diff <= gpu_s.pixels / 500, "{name}: histogram differs by {diff}");
    }
}

#[test]
fn split_view() {
    let Some(g) = gpu() else { return };
    let hockey = load_png("hockey.png");
    let before = upload(g, hockey.w, hockey.h, &hockey.px);
    let after = apply_to_frame(g, &effect("razor.color.creative", &[("look", Value::Choice("teal_orange".into()))]), &before);
    let out = Frame::new(g, hockey.w, hockey.h, "split");
    let split = SplitView::new(g);
    let mut enc = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    split.apply(&mut enc, &before, &after, &out, 0.5);
    g.queue.submit([enc.finish()]);
    let px = read_frame(g, &out);
    let (b, a) = (read_frame(g, &before), read_frame(g, &after));
    let row = 320 * hockey.w as usize;
    assert_eq!(px[row + 100], b[row + 100]);
    assert_eq!(px[row + 800], a[row + 800]);
    assert!(px[row + 480][0] > 0.9 && px[row + 480][2] > 0.9, "divider {:?}", px[row + 480]);
    save_png("Split View.png", hockey.w, hockey.h, &px);
}

fn scope_png(g: &Gpu, scopes: &mut Scopes, img: &Img, label: &str) {
    let frame = upload(g, img.w, img.h, &img.px);
    for kind in ScopeKind::ALL {
        let (w, h) = if kind == ScopeKind::Vectorscope { (384, 384) } else { (512, 256) };
        let s = scopes.compute(g, &frame, kind, w, h);
        save_rgba8(&format!("Scope {label} {}.png", kind.name()), s.width, s.height, &s.pixels);
    }
}

#[test]
fn scopes_render_and_are_fast() {
    let Some(g) = gpu() else { return };
    let mut scopes = Scopes::new(g);
    for name in ["bars", "hockey", "portrait"] {
        scope_png(g, &mut scopes, &load_png(&format!("{name}.png")), name);
    }
    scope_png(g, &mut scopes, &gradient(960, 320), "gradient");

    // A flat gray: the waveform trace is one row at 0.45, the vectorscope a dot in the middle.
    let gray = Img { w: 320, h: 180, px: vec![[0.45, 0.45, 0.45, 1.0]; 320 * 180] };
    let frame = upload(g, gray.w, gray.h, &gray.px);
    let wf = scopes.compute(g, &frame, ScopeKind::Waveform, 256, 128);
    let bright_rows: Vec<u32> = (0..128).filter(|&y| (0..256).all(|x| wf.pixels[((y * 256 + x) * 4 + 1) as usize] > 200)).collect();
    let want = ((1.0 - (0.45 - scopes::WAVE_LO) / (scopes::WAVE_HI - scopes::WAVE_LO)) * 127.0).round() as u32;
    assert_eq!(bright_rows, vec![want], "waveform rows");
    let vs = scopes.compute(g, &frame, ScopeKind::Vectorscope, 128, 128);
    let lit: Vec<(u32, u32)> = (0..128u32)
        .flat_map(|y| (0..128u32).map(move |x| (x, y)))
        .filter(|&(x, y)| vs.pixels[((y * 128 + x) * 4) as usize] > 200 && vs.pixels[((y * 128 + x) * 4 + 2) as usize] > 200)
        .collect();
    assert!(!lit.is_empty() && lit.iter().all(|&(x, y)| (62..=66).contains(&x) && (62..=66).contains(&y)), "vectorscope dot {lit:?}");

    // Every column of a vertical ramp is the same, so every waveform column must be too (960
    // frame columns into 512 bins is where uneven binning shows up as stripes).
    let ramp = Img { w: 960, h: 540, px: (0..540u32).flat_map(|y| std::iter::repeat_n([y as f32 / 539.0, y as f32 / 539.0, y as f32 / 539.0, 1.0], 960)).collect() };
    let frame = upload(g, ramp.w, ramp.h, &ramp.px);
    for kind in [ScopeKind::Waveform, ScopeKind::Parade] {
        let s = scopes.compute(g, &frame, kind, 512, 256);
        let cols = if kind == ScopeKind::Waveform { 0..512u32 } else { 2..168u32 };
        // Rows away from the graticule lines, where the trace is mid-gray, not saturated.
        let sums: Vec<u32> = cols.map(|x| (0..256u32).map(|y| s.pixels[((y * 512 + x) * 4 + 1) as usize] as u32).sum()).collect();
        let (lo, hi) = (*sums.iter().min().unwrap() as f32, *sums.iter().max().unwrap() as f32);
        assert!(hi / lo < 1.03, "{} columns vary {lo}..{hi}", kind.name());
    }

    // Speed at preview size (960x540 frame) on this GPU, every scope per frame.
    let hockey = load_png("hockey.png");
    let frame = upload(g, hockey.w, hockey.h, &hockey.px);
    // Let the GPU clock up first (it idles low).
    let t = Instant::now();
    while t.elapsed().as_secs_f64() < 1.0 {
        let mut enc = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        scopes.encode(&mut enc, &frame, ScopeKind::Waveform, 512, 256);
        g.queue.submit([enc.finish()]);
        let _ = g.device.poll(wgpu::PollType::wait_indefinitely());
    }
    for kind in ScopeKind::ALL {
        let (w, h) = if kind == ScopeKind::Vectorscope { (384, 384) } else { (512, 256) };
        let mut enc = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        scopes.encode(&mut enc, &frame, kind, w, h);
        g.queue.submit([enc.finish()]);
        let _ = g.device.poll(wgpu::PollType::wait_indefinitely());
        let n = 30;
        let t = Instant::now();
        for _ in 0..n {
            let mut enc = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            scopes.encode(&mut enc, &frame, kind, w, h);
            g.queue.submit([enc.finish()]);
            let _ = g.device.poll(wgpu::PollType::wait_indefinitely());
        }
        let ms = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
        eprintln!("scope {} on {}x{}: {ms:.2} ms per frame (submit + wait)", kind.name(), hockey.w, hockey.h);
        assert!(ms < 33.0, "{} too slow for 30 fps: {ms} ms", kind.name());
    }
    // All four together, as the Color page shows them.
    let t = Instant::now();
    for _ in 0..30 {
        let mut enc = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        for kind in ScopeKind::ALL {
            scopes.encode(&mut enc, &frame, kind, 512, 256);
        }
        g.queue.submit([enc.finish()]);
        let _ = g.device.poll(wgpu::PollType::wait_indefinitely());
    }
    eprintln!("all four scopes: {:.2} ms per frame", t.elapsed().as_secs_f64() * 1000.0 / 30.0);
}

#[test]
fn pass_timings() {
    let Some(g) = gpu() else { return };
    let t = Instant::now();
    let shared_passes = passes(g);
    eprintln!("passes() returned in {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
    let _ = shared_passes;
    let hockey = load_png("hockey.png");
    // 1080p frame (the photo stretched), the export case.
    let (w, h) = (1920u32, 1080u32);
    let px: Vec<[f32; 4]> = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| hockey.px[((y * hockey.h / h) * hockey.w + x * hockey.w / w) as usize]).collect();
    let frame = upload(g, w, h, &px);
    let cases = [
        effect("razor.color.basic", &[("exposure", f(0.5)), ("contrast", f(20.0)), ("temperature", f(10.0)), ("vibrance", f(30.0))]),
        effect("razor.color.wheels", &[("lift", wheel(290.0, 0.3)), ("gain_luma", f(0.1))]),
        effect("razor.color.curves", &[("master", curve(&[[0.0, 0.0], [0.3, 0.25], [1.0, 1.0]], false))]),
        effect("razor.color.hue_curves", &[("hue_sat", curve(&[[0.0, 0.5], [0.33, 0.2], [1.0, 0.5]], true))]),
        effect("razor.color.creative", &[("look", Value::Choice("teal_orange".into())), ("sharpen", f(30.0))]),
        effect("razor.color.qualifier", &[("saturation", f(140.0)), ("matte_blur", f(0.0))]),
        effect("razor.color.qualifier", &[("saturation", f(140.0)), ("matte_blur", f(6.0))]),
        effect("razor.color.qualifier", &[("saturation", f(140.0)), ("matte_blur", f(30.0))]),
        effect("razor.color.vignette", &[("amount", f(-40.0))]),
        effect("razor.color.match", &[("ref_l", f(0.55))]),
    ];
    let out = Frame::new(g, w, h, "timing out");
    let mut pool = TexturePool::default();
    // n applies in one submission, then one wait: GPU time per apply without submit latency.
    let mut go = |e: &ResolvedEffect, n: usize| {
        let t = Instant::now();
        let mut enc = g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        for _ in 0..n {
            let mut ctx = PassCtx { gpu: g, encoder: &mut enc, width: w, height: h, scale: 1.0, local: Time::ZERO, rate: Rate::FPS_30, pool: &mut pool, frame: [0.0; 4] };
            pass_for(&e.kind).apply(&mut ctx, e, &frame, &out).unwrap();
        }
        g.queue.submit([enc.finish()]);
        let _ = g.device.poll(wgpu::PollType::wait_indefinitely());
        t.elapsed().as_secs_f64() * 1000.0 / n as f64
    };
    let empty = go(&effect("razor.color.basic", &[]), 1);
    eprintln!("submit + wait of a copy-only frame: {empty:.2} ms");
    // The R7 idles at low clocks; keep it busy for a second first so the numbers are what
    // playback sees, not the clock ramp.
    let t = Instant::now();
    while t.elapsed().as_secs_f64() < 1.5 {
        go(&cases[0], 20);
    }
    // Baseline: a plain texture copy (what an effect at its defaults does) moves the same bytes
    // as a color pass, so it shows what the memory alone costs on this card.
    let copy_ms = (0..3).map(|_| go(&effect("razor.color.basic", &[]), 40)).fold(f64::MAX, f64::min);
    let bytes = (w * h * 8 * 2) as f64;
    eprintln!("1080p frame copy: {copy_ms:.2} ms ({:.1} GB/s effective)", bytes / (copy_ms / 1000.0) / 1e9);
    for e in &cases {
        let first = go(e, 1);
        let ms = (0..3).map(|_| go(e, 40)).fold(f64::MAX, f64::min);
        eprintln!("{} at 1080p: {ms:.2} ms per apply (first call incl. submit {first:.1} ms) {:?}", e.kind, e.params.get("matte_blur"));
    }
}
