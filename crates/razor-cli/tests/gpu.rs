//! GPU checks. They only run with RAZOR_GPU_TESTS=1 (deploy.sh sets it on the helper); the
//! main PC's GPU is for the UI, so plain `cargo test` skips them.
//!
//! RAZOR_TEST_ADAPTER picks the adapter (same SPEC as `--adapter`), default auto.

use razor_cli::fallback::{self, FallbackRenderer};
use razor_cli::frame::{pixel, FrameTex, Readback, ReadbackMode};
use razor_cli::gpu::{self, AdapterSpec, GpuCtx};
use razor_cli::{demo, pattern};
use razor_core::{resolve_frame, Rgba, Time};

fn gpu() -> Option<GpuCtx> {
    if std::env::var("RAZOR_GPU_TESTS").as_deref() != Ok("1") {
        eprintln!("skipped: set RAZOR_GPU_TESTS=1 to run GPU tests");
        return None;
    }
    let spec = AdapterSpec::parse(&std::env::var("RAZOR_TEST_ADAPTER").unwrap_or_default());
    let (g, rep, _) = gpu::open(&spec).expect("open GPU");
    eprintln!("testing on {} ({})", rep.name, rep.backend);
    Some(g)
}

fn to8(c: [f32; 4]) -> [u8; 4] {
    c.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
}

#[test]
fn test_pattern_matches_cpu() {
    let Some(g) = gpu() else { return };
    for (w, h) in [(1280, 720), (333, 77)] {
        let f = FrameTex::new(&g, w, h, "t");
        pattern::draw(&g, &f);
        let mut rb = Readback::new(&g, w, h);
        let rgba = rb.read(&g, &f).unwrap();
        let bad = pattern::check(rgba, w, h);
        assert!(bad.is_empty(), "{w}x{h}: {bad:?}");
    }
}

#[test]
fn demo_frames_match_cpu_blend() {
    let Some(g) = gpu() else { return };
    let p = demo::demo_project();
    let s = p.active_sequence.unwrap();
    let (w, h) = (108, 192);
    let f = FrameTex::new(&g, w, h, "demo");
    let mut rb = Readback::new(&g, w, h);
    let mut r = FallbackRenderer::new(&g);
    for t in [1.0, 3.0, 7.0] {
        let graph = resolve_frame(&p, s, Time::from_secs(t)).unwrap();
        let want = to8(fallback::expected(&fallback::plan(&graph).unwrap()));
        r.render(&g, &graph, &f).unwrap();
        let rgba = rb.read(&g, &f).unwrap();
        for (x, y) in [(0, 0), (w / 2, h / 2), (w - 1, h - 1)] {
            let got = pixel(rgba, w, x, y);
            let diff = got.iter().zip(want.iter()).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
            assert!(diff <= 1, "t={t} ({x},{y}): got {got:?} want {want:?}");
        }
    }
}

#[test]
fn transparent_background_unpremultiplies() {
    let Some(g) = gpu() else { return };
    let mut p = demo::demo_project();
    let s = p.active_sequence.unwrap();
    p.seq_mut(s).unwrap().settings.background = Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
    // At t=1 only the red matte shows. At 50% over a transparent background it must come
    // back as straight red with half alpha, not darkened red.
    let red = p.seq(s).unwrap().video_tracks[0].items[0].id;
    let op = p.seq_mut(s).unwrap().item_mut(red).unwrap().effect_mut("razor.opacity").unwrap();
    op.params.get_mut("opacity").unwrap().value = razor_core::Value::Float(50.0);
    let graph = resolve_frame(&p, s, Time::from_secs(1.0)).unwrap();
    let (w, h) = (16, 16);
    let f = FrameTex::new(&g, w, h, "alpha");
    let mut r = FallbackRenderer::new(&g);
    r.render(&g, &graph, &f).unwrap();
    let mut rb = Readback::new(&g, w, h);
    let px = pixel(rb.read(&g, &f).unwrap(), w, 8, 8);
    // Straight-alpha red #d62828 at alpha 0.5.
    assert!((px[0] as i32 - 0xd6).abs() <= 1 && (px[1] as i32 - 0x28).abs() <= 1 && (px[3] as i32 - 128).abs() <= 1, "{px:?}");
}

#[test]
fn gpu_and_cpu_readback_agree() {
    let Some(g) = gpu() else { return };
    let (w, h) = (257, 131);
    let f = FrameTex::new(&g, w, h, "modes");
    // The opaque test pattern, then a half-transparent matte over a transparent background.
    let mut p = demo::demo_project();
    let s = p.active_sequence.unwrap();
    p.seq_mut(s).unwrap().settings.background = Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
    let graph = resolve_frame(&p, s, Time::from_secs(3.0)).unwrap();
    let mut gpu_rb = Readback::with_mode(&g, w, h, ReadbackMode::Gpu);
    let mut cpu_rb = Readback::with_mode(&g, w, h, ReadbackMode::Cpu);
    let mut r = FallbackRenderer::new(&g);
    for step in 0..2 {
        if step == 0 {
            pattern::draw(&g, &f);
        } else {
            r.render(&g, &graph, &f).unwrap();
        }
        let a = gpu_rb.read(&g, &f).unwrap().to_vec();
        let b = cpu_rb.read(&g, &f).unwrap();
        let worst = a.iter().zip(b.iter()).map(|(x, y)| (*x as i32 - *y as i32).abs()).max().unwrap();
        assert!(worst <= 1, "step {step}: GPU and CPU readback differ by {worst}");
    }
}
