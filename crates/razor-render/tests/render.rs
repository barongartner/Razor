//! Headless GPU tests. Each writes PNGs to F:\Space\Razor\TestMedia\render\ (look at them) and
//! checks pixels numerically where the answer is known.
//!
//! Raw source frames come from ffmpeg (see the commands in the report): testsrc2 at 640x360 in
//! every upload format, with ffmpeg's own RGBA conversion next to each as the reference.

use razor_core::*;
use razor_gpu::{wgpu, Frame, Gpu, PassCtx, VideoPass};
use razor_render::*;
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

const OUT: &str = r"F:\Space\Razor\TestMedia\render";
const RAW: &str = r"F:\Space\Razor\TestMedia\render\raw";

struct Env {
    gpu: Gpu,
    r: Renderer,
    up: Uploader,
}

fn env() -> MutexGuard<'static, Env> {
    static E: OnceLock<Mutex<Env>> = OnceLock::new();
    E.get_or_init(|| {
        let gpu = razor_gpu::open(None).expect("gpu");
        eprintln!("GPU: {}", gpu.describe());
        let mut r = Renderer::new(&gpu);
        r.add_video_passes(vec![Box::new(Invert::new(&gpu)), Box::new(FillRed)]);
        r.wait_fonts();
        let up = Uploader::new(&gpu);
        Mutex::new(Env { gpu, r, up })
    })
    .lock()
    .unwrap_or_else(|e| e.into_inner())
}

// ---------- test passes ----------

/// `test.invert`: inverts premultiplied color.
struct Invert {
    pipe: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

impl Invert {
    fn new(gpu: &Gpu) -> Invert {
        let src = r#"
@group(0) @binding(0) var t: texture_2d<f32>;
struct V { @builtin(position) pos: vec4<f32> };
@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    var o: V;
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return o;
}
@fragment fn fs(v: V) -> @location(0) vec4<f32> {
    let c = textureLoad(t, vec2<i32>(floor(v.pos.xy)), 0);
    return vec4<f32>(vec3<f32>(c.a) - c.rgb, c.a);
}
"#;
        let m = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(src.into()) });
        let layout = gpu.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pl = gpu.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        let pipe = gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&pl),
            vertex: wgpu::VertexState { module: &m, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &m,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: razor_gpu::FRAME_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Invert { pipe, layout }
    }
}

impl VideoPass for Invert {
    fn kinds(&self) -> &'static [&'static str] {
        &["test.invert"]
    }
    fn apply(&self, ctx: &mut PassCtx, _e: &ResolvedEffect, input: &Frame, output: &Frame) -> anyhow::Result<()> {
        let bg = ctx.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&input.view) }],
        });
        let mut rp = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &output.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        rp.set_pipeline(&self.pipe);
        rp.set_bind_group(0, &bg, &[]);
        rp.draw(0..3, 0..1);
        Ok(())
    }
}

/// `test.red`: output is solid red (a clear, no shader).
struct FillRed;
impl VideoPass for FillRed {
    fn kinds(&self) -> &'static [&'static str] {
        &["test.red"]
    }
    fn apply(&self, ctx: &mut PassCtx, _e: &ResolvedEffect, _input: &Frame, output: &Frame) -> anyhow::Result<()> {
        ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &output.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::RED), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        Ok(())
    }
}

// ---------- helpers ----------

fn eff(kind: &str, params: &[(&str, Value)]) -> ResolvedEffect {
    let params: BTreeMap<String, Value> = params.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    ResolvedEffect { id: EffectId(1), kind: kind.into(), params, mask: None }
}

fn xform(params: &[(&str, Value)]) -> ResolvedEffect {
    eff("razor.transform", params)
}

fn opac(pct: f64, blend: &str) -> ResolvedEffect {
    eff("razor.opacity", &[("opacity", Value::Float(pct)), ("blend", Value::Choice(blend.into()))])
}

fn layer(source: LayerSource, effects: Vec<ResolvedEffect>) -> Layer {
    Layer { item: ItemId(1), track: TrackId(1), local: Time::from_secs(1.0), duration: Time::from_secs(3.0), source, effects }
}

fn media(id: u64, effects: Vec<ResolvedEffect>) -> Layer {
    layer(LayerSource::Media { media: MediaId(id), time: Time::ZERO, blend: FrameBlend::Nearest, rate: 1.0 }, effects)
}

fn solid(c: Rgba) -> Layer {
    layer(LayerSource::Generator { effect: eff("razor.gen.solid", &[("color", Value::Color(c))]) }, vec![])
}

fn graph(w: u32, h: u32, layers: Vec<Layer>) -> FrameGraph {
    FrameGraph { width: w, height: h, rate: Rate::FPS_30, time: Time::ZERO, background: Rgba::rgb(0.08, 0.08, 0.1), layers, captions: vec![] }
}

struct Shot {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

impl Shot {
    fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.w + x) * 4) as usize;
        [self.px[i], self.px[i + 1], self.px[i + 2], self.px[i + 3]]
    }
}

fn shoot(e: &mut Env, g: &FrameGraph, src: &dyn FrameSources, w: u32, h: u32, name: &str) -> Shot {
    let scale = h as f32 / g.height as f32;
    let f = e.r.render(g, src, w, h, scale).expect("render");
    let px = e.r.read_rgba8(&f).expect("read");
    e.r.recycle(f);
    if !name.is_empty() {
        save_png(format!(r"{OUT}\{name}.png"), w, h, &px).unwrap();
    }
    Shot { w, h, px }
}

/// Tile shots left to right into one PNG.
fn sheet(name: &str, shots: &[Shot]) {
    let h = shots.iter().map(|s| s.h).max().unwrap();
    let w: u32 = shots.iter().map(|s| s.w + 4).sum();
    let mut out = vec![40u8; (w * h * 4) as usize];
    let mut x0 = 0;
    for s in shots {
        for y in 0..s.h {
            let src = &s.px[(y * s.w * 4) as usize..((y + 1) * s.w * 4) as usize];
            let d = ((y * w + x0) * 4) as usize;
            out[d..d + src.len()].copy_from_slice(src);
        }
        x0 += s.w + 4;
    }
    save_png(format!(r"{OUT}\{name}.png"), w, h, &out).unwrap();
}

fn read(name: &str) -> Vec<u8> {
    std::fs::read(format!(r"{RAW}\{name}")).unwrap_or_else(|e| panic!("{name}: {e} (generate the raw frames first)"))
}

fn cpu_frame<'a>(data: &'a [u8], format: PixelFormat, w: u32, h: u32) -> CpuFrame<'a> {
    let mut planes: [&[u8]; 3] = [&[], &[], &[]];
    let mut strides = [0usize; 3];
    let mut at = 0;
    for i in 0..format.planes() {
        let (pw, ph) = format.plane_size(i, w, h);
        let row = pw as usize * format.texel_bytes(i);
        planes[i] = &data[at..at + row * ph as usize];
        strides[i] = row;
        at += row * ph as usize;
    }
    CpuFrame { format, width: w, height: h, planes, strides, matrix: ColorMatrix::Bt709, full_range: false, transfer: Transfer::Sdr, rotation: Rotation::R0 }
}

fn mean_abs_diff(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let mut s = 0u64;
    let mut n = 0u64;
    for (p, q) in a.chunks(4).zip(b.chunks(4)) {
        for c in 0..3 {
            s += (p[c] as i32 - q[c] as i32).unsigned_abs() as u64;
            n += 1;
        }
    }
    s as f64 / n as f64
}

fn upload_read(e: &mut Env, f: &CpuFrame) -> Vec<u8> {
    let fr = e.up.upload(&e.gpu, f).expect("upload");
    let px = e.r.read_rgba8(&fr).unwrap();
    px
}

/// The testsrc2 card as media 1.
fn card(e: &mut Env) -> StillSources {
    let data = read("src.rgba");
    let f = e.up.upload(&e.gpu, &CpuFrame::rgba(640, 360, &data)).unwrap();
    let mut s = StillSources::default();
    s.frames.insert(MediaId(1), f);
    s
}

// ---------- tests ----------

#[test]
fn upload_formats_match_ffmpeg() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    let cases = [
        ("nv12", PixelFormat::Nv12),
        ("yuv420p", PixelFormat::Yuv420p),
        ("yuv420p10le", PixelFormat::Yuv420p10),
        ("p010le", PixelFormat::P010),
        ("yuv422p", PixelFormat::Yuv422p),
        ("yuv422p10le", PixelFormat::Yuv422p10),
        ("yuv444p", PixelFormat::Yuv444p),
        ("yuv444p10le", PixelFormat::Yuv444p10),
    ];
    let mut shots = Vec::new();
    for (name, fmt) in cases {
        let raw = read(&format!("{name}.raw"));
        let reference = read(&format!("{name}.rgba"));
        let px = upload_read(&mut e, &cpu_frame(&raw, fmt, 640, 360));
        let d = mean_abs_diff(&px, &reference);
        eprintln!("{name}: mean abs diff vs ffmpeg {d:.3}");
        assert!(d < 2.0, "{name}: mean abs diff {d}");
        if shots.len() < 3 {
            shots.push(Shot { w: 640, h: 360, px });
        }
    }
    // Full range BT.601.
    let raw = read("nv12_601_full.raw");
    let mut f = cpu_frame(&raw, PixelFormat::Nv12, 640, 360);
    f.matrix = ColorMatrix::Bt601;
    f.full_range = true;
    let px = upload_read(&mut e, &f);
    let d = mean_abs_diff(&px, &read("nv12_601_full.rgba"));
    eprintln!("nv12 601 full: {d:.3}");
    assert!(d < 2.0, "601 full range: {d}");
    // RGBA and BGRA are exact.
    let src = read("src.rgba");
    let px = upload_read(&mut e, &CpuFrame::rgba(640, 360, &src));
    assert!(mean_abs_diff(&px, &src) < 0.01);
    let bgra = read("src.bgra");
    let mut f = CpuFrame::rgba(640, 360, &bgra);
    f.format = PixelFormat::Bgra;
    let px = upload_read(&mut e, &f);
    assert!(mean_abs_diff(&px, &src) < 0.01);
    // Gray.
    let gray: Vec<u8> = (0..640 * 360).map(|i| ((i % 640) * 255 / 639) as u8).collect();
    let mut f = cpu_frame(&gray, PixelFormat::Gray, 640, 360);
    f.full_range = true;
    let px = upload_read(&mut e, &f);
    assert_eq!(&px[0..3], &[0, 0, 0]);
    assert_eq!(&px[639 * 4..639 * 4 + 3], &[255, 255, 255]);
    shots.push(Shot { w: 640, h: 360, px });
    sheet("upload_formats", &shots);
}

#[test]
fn nv12_readback_round_trips() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    let raw = read("nv12.raw");
    let fr = e.up.upload(&e.gpu, &cpu_frame(&raw, PixelFormat::Nv12, 640, 360)).unwrap();
    let back = e.r.read_nv12(&fr, ColorMatrix::Bt709, false).unwrap();
    assert_eq!(back.len(), raw.len());
    let n = 640 * 360;
    let dy = raw[..n].iter().zip(&back[..n]).map(|(a, b)| (*a as i32 - *b as i32).abs()).sum::<i32>() as f64 / n as f64;
    let duv = raw[n..].iter().zip(&back[n..]).map(|(a, b)| (*a as i32 - *b as i32).abs()).sum::<i32>() as f64 / (n / 2) as f64;
    eprintln!("nv12 round trip: luma {dy:.3}, chroma {duv:.3}");
    assert!(dy < 0.6, "luma {dy}");
    assert!(duv < 2.5, "chroma {duv}");
}

#[test]
fn upload_rotation_matches_transpose() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    let raw = read("nv12.raw");
    let mut f = cpu_frame(&raw, PixelFormat::Nv12, 640, 360);
    f.rotation = Rotation::R90;
    let fr = e.up.upload(&e.gpu, &f).unwrap();
    assert_eq!((fr.width, fr.height), (360, 640));
    let px = e.r.read_rgba8(&fr).unwrap();
    let d = mean_abs_diff(&px, &read("nv12_rot90.rgba"));
    eprintln!("rot90: {d:.3}");
    assert!(d < 2.0, "rotation: {d}");
    save_png(format!(r"{OUT}\upload_rot90.png"), 360, 640, &px).unwrap();
    for (rot, name) in [(Rotation::R180, "upload_rot180"), (Rotation::R270, "upload_rot270")] {
        f.rotation = rot;
        let fr = e.up.upload(&e.gpu, &f).unwrap();
        let px = e.r.read_rgba8(&fr).unwrap();
        save_png(format!(r"{OUT}\{name}.png"), fr.width, fr.height, &px).unwrap();
    }
}

#[test]
fn upload_hlg_tone_maps_to_sdr() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    let raw = read("hlg_yuv420p10le.raw");
    let mut f = cpu_frame(&raw, PixelFormat::Yuv420p10, 640, 360);
    f.matrix = ColorMatrix::Bt2020;
    f.transfer = Transfer::Hlg;
    let px = upload_read(&mut e, &f);
    save_png(format!(r"{OUT}\upload_hlg.png"), 640, 360, &px).unwrap();
    // CPU reference of the same chain (BT.2020 YCbCr, HLG inverse OETF, OOTF for 1000 nits,
    // BT.2020 to 709, 203 nits to SDR white, shoulder, gamma 2.4) at the middle of each bar.
    // zscale puts SDR white near 100 nits when it made this HLG file, so the result is darker
    // than the SDR source by design (BT.2408 maps 203 nits to SDR white).
    let (w, h) = (640usize, 360usize);
    let s16 = |o: usize| u16::from_le_bytes([raw[o * 2], raw[o * 2 + 1]]) as f64;
    let src = read("src.rgba");
    for x in [50usize, 160, 270, 370, 480, 590] {
        let y = 200usize;
        let yv = s16(y * w + x);
        let u = s16(w * h + (y / 2) * (w / 2) + x / 2);
        let v = s16(w * h + w * h / 4 + (y / 2) * (w / 2) + x / 2);
        let (yn, cb, cr) = ((yv - 64.0) / 876.0, (u - 512.0) / 896.0, (v - 512.0) / 896.0);
        let (kr, kb) = (0.2627, 0.0593);
        let r = yn + 2.0 * (1.0 - kr) * cr;
        let b = yn + 2.0 * (1.0 - kb) * cb;
        let g = (yn - kr * r - kb * b) / (1.0 - kr - kb);
        let inv = |e: f64| {
            let e = e.clamp(0.0, 1.0);
            if e <= 0.5 { e * e / 3.0 } else { (((e - 0.55991073) / 0.17883277).exp() + 0.28466892) / 12.0 }
        };
        let lin = [inv(r), inv(g), inv(b)];
        let ys = (0.2627 * lin[0] + 0.6780 * lin[1] + 0.0593 * lin[2]).max(1e-6);
        let nits = lin.map(|c| 1000.0 * ys.powf(0.2) * c);
        let m = [[1.6605, -0.5876, -0.0728], [-0.1246, 1.1329, -0.0083], [-0.0182, -0.1006, 1.1187]];
        let mut l709 = [0.0f64; 3];
        for i in 0..3 {
            l709[i] = ((m[i][0] * nits[0] + m[i][1] * nits[1] + m[i][2] * nits[2]) / 203.0).max(0.0);
        }
        let l = (0.2126 * l709[0] + 0.7152 * l709[1] + 0.0722 * l709[2]).max(1e-6);
        let sh = if l <= 0.6 { l } else { 0.6 + 0.4 * (1.0 - (-(l - 0.6) / 0.4).exp()) };
        let want = l709.map(|c| ((c * sh / l).min(1.0).powf(1.0 / 2.4) * 255.0).round() as i32);
        let i = (y * w + x) * 4;
        let got = [px[i] as i32, px[i + 1] as i32, px[i + 2] as i32];
        for c in 0..3 {
            assert!((got[c] - want[c]).abs() <= 4, "bar at x={x}: got {got:?}, reference {want:?}");
        }
        // Same hue as the SDR source: the strongest channel matches.
        let s = &src[i..i + 3];
        let top = |p: &[i32]| (0..3).max_by_key(|&c| p[c]).unwrap();
        let s_i: Vec<i32> = s.iter().map(|&v| v as i32).collect();
        if s_i.iter().filter(|&&v| v > 200).count() == 1 {
            assert_eq!(top(&got), top(&s_i), "bar at x={x}: hue changed {got:?} vs source {s_i:?}");
        }
    }
}

#[test]
fn transform_fit_fill_and_friends() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    let s = card(&mut e);
    // Vertical canvas, 16:9 card.
    let fit = shoot(&mut e, &graph(1080, 1920, vec![media(1, vec![xform(&[("fit", Value::Choice("fit".into()))])])]), &s, 540, 960, "transform_fit");
    let fill = shoot(&mut e, &graph(1080, 1920, vec![media(1, vec![xform(&[("fit", Value::Choice("fill".into()))])])]), &s, 540, 960, "transform_fill");
    // Letterbox: background above the picture with fit, picture everywhere with fill.
    let bg = fit.at(270, 100);
    assert!(bg[0] < 30 && bg[2] < 35, "fit leaves background at the top: {bg:?}");
    let top = fill.at(270, 100);
    assert!(top != bg, "fill covers the top");
    let misc = shoot(
        &mut e,
        &graph(
            1080,
            1920,
            vec![
                media(1, vec![xform(&[("fit", Value::Choice("fill".into()))]), opac(100.0, "normal")]),
                media(
                    1,
                    vec![
                        xform(&[
                            ("scale", Value::Float(45.0)),
                            ("rotation", Value::Float(15.0)),
                            ("position", Value::Vec2([0.5, 0.3])),
                            ("crop_left", Value::Float(10.0)),
                            ("crop_bottom", Value::Float(20.0)),
                        ]),
                        opac(100.0, "normal"),
                    ],
                ),
                media(1, vec![xform(&[("scale", Value::Float(40.0)), ("position", Value::Vec2([0.5, 0.75])), ("flip_h", Value::Bool(true)), ("anchor", Value::Vec2([0.5, 0.5]))]), opac(70.0, "normal")]),
            ],
        ),
        &s,
        540,
        960,
        "transform_misc",
    );
    assert_eq!(misc.w, 540);
    // fit "none": the 640x360 card at native size on a 1920x1080 sequence covers a third of the
    // width, centered (Premiere import with Scale to Frame Size off).
    let none = shoot(&mut e, &graph(1920, 1080, vec![media(1, vec![xform(&[("fit", Value::Choice("none".into()))])])]), &s, 960, 540, "transform_none");
    let bgc = none.at(300, 270);
    assert!(bgc[0] < 30 && bgc[2] < 35, "outside the native-size card is background: {bgc:?}");
    let inside = none.at(340, 270);
    assert!(inside != bgc, "card starts at x=320 of 960: {inside:?}");
    let right = none.at(650, 270);
    assert!(right[0] < 30 && right[2] < 35, "card ends at x=640 of 960: {right:?}");
    sheet("transform_sheet", &[fit, fill, misc]);
}

fn blend_ref(mode: &str, cb: f32, cs: f32) -> f32 {
    let hard = |b: f32, s: f32| if s <= 0.5 { b * 2.0 * s } else { let t = 2.0 * s - 1.0; b + t - b * t };
    match mode {
        "add" => cb + cs,
        "multiply" => cb * cs,
        "screen" => cb + cs - cb * cs,
        "overlay" => hard(cs, cb),
        "soft_light" => {
            if cs <= 0.5 {
                cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
            } else {
                let d = if cb <= 0.25 { ((16.0 * cb - 12.0) * cb + 4.0) * cb } else { cb.sqrt() };
                cb + (2.0 * cs - 1.0) * (d - cb)
            }
        }
        "hard_light" => hard(cb, cs),
        "darken" => cb.min(cs),
        "lighten" => cb.max(cs),
        "difference" => (cb - cs).abs(),
        "color_dodge" => if cb <= 0.0 { 0.0 } else if cs >= 1.0 { 1.0 } else { (cb / (1.0 - cs)).min(1.0) },
        "color_burn" => if cb >= 1.0 { 1.0 } else if cs <= 0.0 { 0.0 } else { 1.0 - ((1.0 - cb) / cs).min(1.0) },
        _ => cs,
    }
}

#[test]
fn every_blend_mode() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    let s = card(&mut e);
    let modes = razor_render::compositor::blend_modes();
    assert_eq!(modes.len(), 12);
    let base = Rgba::rgb(0.6, 0.4, 0.2);
    let top = Rgba::rgb(0.3, 0.5, 0.9);
    let mut shots = Vec::new();
    for m in modes {
        // Numeric: two solids.
        let mut l2 = solid(top);
        l2.effects.push(opac(100.0, m));
        let g = graph(64, 64, vec![solid(base), l2]);
        let shot = shoot(&mut e, &g, &NoSources, 64, 64, "");
        let got = shot.at(32, 32);
        for (c, (b, t)) in [(base.r, top.r), (base.g, top.g), (base.b, top.b)].into_iter().enumerate() {
            let want = (blend_ref(m, b, t).clamp(0.0, 1.0) * 255.0).round() as i32;
            assert!((got[c] as i32 - want).abs() <= 2, "{m} channel {c}: got {} want {want}", got[c]);
        }
        // Visual: the card over a gradient-ish base, half opacity.
        let g = graph(
            640,
            360,
            vec![
                media(1, vec![xform(&[("flip_h", Value::Bool(true)), ("flip_v", Value::Bool(true))])]),
                media(1, vec![xform(&[("scale", Value::Float(80.0))]), opac(100.0, m)]),
            ],
        );
        shots.push(shoot(&mut e, &g, &s, 320, 180, &format!("blend_{m}")));
    }
    sheet("blend_modes_1", &shots[..6]);
    sheet("blend_modes_2", &shots[6..]);
}

fn mask_shape(kind: MaskKind, rect: [f64; 4], feather: f64, mode: MaskMode, invert: bool) -> ResolvedMaskShape {
    ResolvedMaskShape { kind, rect, points: vec![], feather, expansion: 0.0, opacity: 100.0, invert, mode, matte: None }
}

#[test]
fn masks_feather_invert_and_modes() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    let s = card(&mut e);
    let with_mask = |shapes: Vec<ResolvedMaskShape>| {
        let mut red = eff("test.red", &[]);
        red.mask = Some(ResolvedMask { shapes });
        graph(1920, 1080, vec![media(1, vec![xform(&[]), red])])
    };
    let a = shoot(&mut e, &with_mask(vec![mask_shape(MaskKind::Ellipse, [0.25, 0.2, 0.5, 0.6], 80.0, MaskMode::Add, false)]), &s, 640, 360, "mask_ellipse_feather");
    // Center is red, far corner is the card, the feathered edge is in between.
    let c = a.at(320, 180);
    assert!(c[0] > 240 && c[1] < 20 && c[2] < 20, "center red: {c:?}");
    let k = a.at(10, 10);
    assert!(!(k[0] > 240 && k[1] < 20 && k[2] < 20), "corner untouched: {k:?}");
    let b = shoot(&mut e, &with_mask(vec![mask_shape(MaskKind::Rect, [0.3, 0.3, 0.4, 0.4], 0.0, MaskMode::Add, true)]), &s, 640, 360, "mask_rect_invert");
    let k = b.at(10, 10);
    assert!(k[0] > 240 && k[1] < 20 && k[2] < 20, "inverted rect paints the corner: {k:?}");
    let mut pen = mask_shape(MaskKind::Pen, [0.0; 4], 20.0, MaskMode::Add, false);
    pen.points = vec![[0.5, 0.1], [0.9, 0.9], [0.1, 0.9]];
    let hole = mask_shape(MaskKind::Ellipse, [0.42, 0.55, 0.16, 0.25], 10.0, MaskMode::Subtract, false);
    let c = shoot(&mut e, &with_mask(vec![pen, hole]), &s, 640, 360, "mask_pen_subtract");
    let inside = c.at(320, 300);
    assert!(inside[0] > 240 && inside[1] < 20 && inside[2] < 20, "triangle red: {inside:?}");
    let hole_px = c.at(320, 240);
    assert!(!(hole_px[0] > 240 && hole_px[1] < 20 && hole_px[2] < 20), "subtracted hole shows the card: {hole_px:?}");
    let i1 = mask_shape(MaskKind::Rect, [0.1, 0.1, 0.5, 0.8], 0.0, MaskMode::Add, false);
    let i2 = mask_shape(MaskKind::Ellipse, [0.3, 0.1, 0.6, 0.8], 0.0, MaskMode::Intersect, false);
    let d = shoot(&mut e, &with_mask(vec![i1, i2]), &s, 640, 360, "mask_intersect");
    sheet("mask_sheet", &[a, b, c, d]);
}

struct MatteSources {
    inner: StillSources,
    matte: Frame,
}
impl FrameSources for MatteSources {
    fn frame(&self, m: MediaId, t: Time) -> Option<&Frame> {
        self.inner.frame(m, t)
    }
    fn matte(&self, path: &str, _t: Time) -> Option<&Frame> {
        (path == "matte").then_some(&self.matte)
    }
}

#[test]
fn matte_mask_follows_the_source_frame() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    // Gray matte: black left half, white right half, at the card's own size.
    let gray: Vec<u8> = (0..640 * 360).map(|i| if i % 640 < 320 { 0 } else { 255 }).collect();
    let mut f = cpu_frame(&gray, PixelFormat::Gray, 640, 360);
    f.full_range = true;
    let matte = e.up.upload(&e.gpu, &f).unwrap();
    let s = MatteSources { inner: card(&mut e), matte };
    let mk = |path: &str, feather: f64| {
        let mut red = eff("test.red", &[]);
        let mut sh = mask_shape(MaskKind::Matte, [0.0; 4], feather, MaskMode::Add, false);
        sh.matte = Some((path.to_string(), Time::ZERO));
        red.mask = Some(ResolvedMask { shapes: vec![sh] });
        // Vertical canvas: the card is letterboxed, so the matte must map to the picture, not
        // the whole frame.
        graph(1080, 1920, vec![media(1, vec![xform(&[]), red])])
    };
    let a = shoot(&mut e, &mk("matte", 0.0), &s, 540, 960, "matte_mask");
    let right = a.at(400, 480);
    assert!(right[0] > 240 && right[1] < 20 && right[2] < 20, "white matte side is red: {right:?}");
    let left = a.at(140, 480);
    assert!(!(left[0] > 240 && left[1] < 20 && left[2] < 20), "black matte side shows the card: {left:?}");
    let letterbox = a.at(400, 100);
    assert!(letterbox[0] < 40, "outside the picture the matte is empty: {letterbox:?}");
    let b = shoot(&mut e, &mk("matte", 60.0), &s, 540, 960, "matte_mask_feather");
    // Feather softens the edge both ways. Left of it the card is yellow, so red shows as less
    // green; right of it the hard mask is pure red, so the feather lets some card back in.
    let (l0, l1) = (a.at(264, 480), b.at(264, 480));
    assert!((l1[1] as i32) < l0[1] as i32 - 8, "feather spreads red left: {l1:?} vs {l0:?}");
    let (r0, r1) = (a.at(278, 480), b.at(278, 480));
    assert!(r1[1] as i32 + r1[2] as i32 > r0[1] as i32 + r0[2] as i32 + 8, "feather lets the card back right: {r1:?} vs {r0:?}");
    let c = shoot(&mut e, &mk("missing", 0.0), &s, 540, 960, "");
    let r = c.at(400, 480);
    assert!(!(r[0] > 240 && r[1] < 20 && r[2] < 20), "missing matte masks nothing: {r:?}");
    sheet("matte_sheet", &[a, b]);
}

fn style(size: f64) -> TextStyle {
    TextStyle { size, ..TextStyle::default() }
}

fn title_layer(t: Title, local: f64, dur: f64) -> Layer {
    layer(LayerSource::Title { title: t, local: Time::from_secs(local), duration: Time::from_secs(dur) }, vec![xform(&[]), opac(100.0, "normal")])
}

fn title(text: &str, st: TextStyle, pos: [f64; 2]) -> Title {
    Title { text: text.into(), style: st, position: pos, max_width: 0.9, anim_in: TextAnim::None, anim_out: TextAnim::None, anim_duration: Time::from_millis(400) }
}

#[test]
fn title_styles() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    let s = card(&mut e);
    let bgl = media(1, vec![xform(&[("fit", Value::Choice("fill".into()))])]);
    let mut stroke = style(120.0);
    stroke.stroke = Some((Rgba::BLACK, 8.0));
    let mut shadow = style(110.0);
    shadow.shadow = Some(Shadow { color: Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.85 }, offset: [8.0, 10.0], blur: 18.0 });
    shadow.color = Rgba::rgb(1.0, 0.85, 0.1);
    let mut boxed = style(64.0);
    boxed.background = Some((Rgba { r: 0.05, g: 0.05, b: 0.05, a: 0.8 }, 24.0));
    boxed.weight = 500;
    boxed.align = Align::Left;
    let mut caps = style(70.0);
    caps.uppercase = true;
    caps.tracking = 200.0;
    caps.italic = true;
    caps.font = "SF Pro Rounded".into();
    let g = graph(
        1080,
        1920,
        vec![
            bgl,
            title_layer(title("Stroke Title", stroke, [0.5, 0.15]), 1.0, 3.0),
            title_layer(title("Soft Shadow", shadow, [0.5, 0.35]), 1.0, 3.0),
            title_layer(title("Boxed left aligned text that wraps onto more than one line", boxed, [0.5, 0.58]), 1.0, 3.0),
            title_layer(title("rounded italic tracked", caps, [0.5, 0.82]), 1.0, 3.0),
        ],
    );
    let shot = shoot(&mut e, &g, &s, 1080, 1920, "title_styles");
    // Some white glyph pixels near the stroke title's center line.
    let row = (0.15 * 1920.0) as u32;
    let white = (200..880).filter(|&x| shot.at(x, row)[0] > 240 && shot.at(x, row)[1] > 240).count();
    let black = (200..880).filter(|&x| shot.at(x, row)[0] < 15 && shot.at(x, row)[1] < 15).count();
    assert!(white > 20 && black > 10, "fill and stroke on the title row: white {white} black {black}");
    // Second render hits the cache.
    let f = e.r.render(&g, &s, 1080, 1920, 1.0).unwrap();
    assert_eq!(e.r.stats.text_misses, 0);
    e.r.recycle(f);
}

#[test]
fn title_animations() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    let s = card(&mut e);
    let anims = [TextAnim::Fade, TextAnim::SlideUp, TextAnim::Pop, TextAnim::Typewriter, TextAnim::WordByWord, TextAnim::SlideLeft];
    let mut all = Vec::new();
    for a in anims {
        let mut shots = Vec::new();
        for t in [0.05, 0.15, 0.25, 0.6] {
            let mut st = style(100.0);
            st.stroke = Some((Rgba::BLACK, 5.0));
            let mut tt = title("Big Game Tonight", st, [0.5, 0.5]);
            tt.anim_in = a;
            tt.anim_out = a;
            let g = graph(1080, 1080, vec![media(1, vec![xform(&[("fit", Value::Choice("fill".into()))])]), title_layer(tt, t, 3.0)]);
            shots.push(shoot(&mut e, &g, &s, 360, 360, ""));
        }
        // Out animation, 0.1 s before the end.
        let mut st = style(100.0);
        st.stroke = Some((Rgba::BLACK, 5.0));
        let mut tt = title("Big Game Tonight", st, [0.5, 0.5]);
        tt.anim_out = a;
        let g = graph(1080, 1080, vec![media(1, vec![xform(&[("fit", Value::Choice("fill".into()))])]), title_layer(tt, 2.9, 3.0)]);
        shots.push(shoot(&mut e, &g, &s, 360, 360, ""));
        sheet(&format!("title_anim_{a:?}"), &shots);
        all.push(shots);
    }
    // Typewriter at 0.05 s shows less ink than at 0.6 s.
    let ink = |s: &Shot| s.px.chunks(4).filter(|p| p[0] > 245 && p[1] > 245 && p[2] > 245).count();
    let tw = &all[3];
    assert!(ink(&tw[0]) < ink(&tw[3]), "typewriter reveals over time");
    // Fade at 0.05 s is fainter than at 0.6 s.
    assert!(ink(&all[0][0]) < ink(&all[0][3]));
}

#[test]
fn captions_highlight_and_word_pop() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    let s = card(&mut e);
    let mut st = style(78.0);
    st.stroke = Some((Rgba::BLACK, 6.0));
    st.uppercase = true;
    let words = ["this", "is", "the", "highlight", "look"];
    let mk = |look: CaptionLook, spoken: usize| CaptionDraw {
        track: CaptionTrackId(1),
        style: st.clone(),
        look,
        highlight: Some(Rgba::rgb(1.0, 0.85, 0.0)),
        position: [0.5, 0.7],
        text: words.join(" "),
        words: words.iter().enumerate().map(|(i, w)| (w.to_string(), i < spoken)).collect(),
        progress: 0.5,
        current_word_age: Some(Time::from_millis(60)),
    };
    let mut shots = Vec::new();
    for (look, spoken, name) in [
        (CaptionLook::Subtitle, 4, "caption_subtitle"),
        (CaptionLook::Highlight, 4, "caption_highlight"),
        (CaptionLook::WordPop, 4, "caption_wordpop"),
    ] {
        let mut g = graph(1080, 1920, vec![solid(Rgba::rgb(0.12, 0.14, 0.2)), media(1, vec![xform(&[("scale", Value::Float(90.0)), ("position", Value::Vec2([0.5, 0.3]))])])]);
        g.captions.push(mk(look, spoken));
        shots.push(shoot(&mut e, &g, &s, 540, 960, name));
    }
    // The highlight look has yellow glyph pixels; the subtitle look doesn't.
    let yellow = |s: &Shot| s.px.chunks(4).filter(|p| p[0] > 230 && p[1] > 190 && p[1] < 235 && p[2] < 40).count();
    assert!(yellow(&shots[1]) > 50, "highlighted word: {}", yellow(&shots[1]));
    assert!(yellow(&shots[1]) > 4 * yellow(&shots[0]) + 10);
    sheet("caption_sheet", &shots);
}

#[test]
fn shapes_sdf() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    let shape = |kind: ShapeKind, rect: [f64; 4], fill: Option<Rgba>, stroke: Option<(Rgba, f64)>| {
        layer(LayerSource::Shape { shape: Shape { kind, rect, fill, stroke } }, vec![xform(&[]), opac(100.0, "normal")])
    };
    let g = graph(
        1920,
        1080,
        vec![
            shape(ShapeKind::Rect { corner_radius: 60.0 }, [0.05, 0.1, 0.4, 0.5], Some(Rgba::rgb(0.1, 0.5, 1.0)), Some((Rgba::WHITE, 10.0))),
            shape(ShapeKind::Ellipse, [0.55, 0.1, 0.4, 0.5], Some(Rgba::rgb(1.0, 0.3, 0.2)), None),
            shape(ShapeKind::Ellipse, [0.6, 0.65, 0.3, 0.3], None, Some((Rgba::rgb(0.2, 1.0, 0.4), 14.0))),
            shape(ShapeKind::Line, [0.05, 0.9, 0.45, -0.2], None, Some((Rgba::rgb(1.0, 0.9, 0.2), 12.0))),
        ],
    );
    let shot = shoot(&mut e, &g, &NoSources, 960, 540, "shapes");
    let c = shot.at((0.25 * 960.0) as u32, (0.35 * 540.0) as u32);
    assert!(c[2] > 230 && c[0] < 40, "rect fill blue: {c:?}");
    let c = shot.at((0.75 * 960.0) as u32, (0.35 * 540.0) as u32);
    assert!(c[0] > 240 && c[1] < 100, "ellipse red: {c:?}");
    // Ellipse corner (inside the bounds, outside the ellipse) is background.
    let c = shot.at((0.56 * 960.0) as u32, (0.11 * 540.0) as u32);
    assert!(c[0] < 40, "outside ellipse: {c:?}");
    // Stroke-only ellipse: ring is green, middle is background.
    let c = shot.at((0.75 * 960.0) as u32, (0.8 * 540.0) as u32);
    assert!(c[1] < 40, "hollow middle: {c:?}");
}

#[test]
fn nested_sequence_and_adjustment_layer() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    let s = card(&mut e);
    // Nested: a 16:9 sequence holding the card with a title, used at 60% scale and rotated.
    let mut st = style(90.0);
    st.stroke = Some((Rgba::BLACK, 6.0));
    let inner = graph(1920, 1080, vec![media(1, vec![xform(&[])]), title_layer(title("NESTED", st, [0.5, 0.5]), 1.0, 3.0)]);
    let nested = layer(LayerSource::Nested { graph: Box::new(inner) }, vec![xform(&[("scale", Value::Float(60.0)), ("rotation", Value::Float(-8.0))]), opac(100.0, "normal")]);
    let g = graph(1080, 1920, vec![solid(Rgba::rgb(0.15, 0.3, 0.2)), nested]);
    let n = shoot(&mut e, &g, &s, 540, 960, "nested");
    let c = n.at(270, 100);
    assert!((c[1] as i32 - 77).abs() < 6, "solid shows around the nested clip: {c:?}");
    // Adjustment layer inverting only the top half (cropped).
    let adj = layer(LayerSource::Adjustment, vec![xform(&[("crop_bottom", Value::Float(50.0))]), opac(100.0, "normal"), eff("test.invert", &[])]);
    let g = graph(1920, 1080, vec![media(1, vec![xform(&[])]), adj]);
    let a = shoot(&mut e, &g, &s, 640, 360, "adjustment");
    let plain = shoot(&mut e, &graph(1920, 1080, vec![media(1, vec![xform(&[])])]), &s, 640, 360, "");
    let (t1, t0) = (a.at(320, 60), plain.at(320, 60));
    for c in 0..3 {
        assert!((t1[c] as i32 - (255 - t0[c] as i32)).abs() <= 3, "top half inverted: {t1:?} vs {t0:?}");
    }
    let (b1, b0) = (a.at(320, 300), plain.at(320, 300));
    assert_eq!(b1, b0, "bottom half untouched");
    // Effects on a clip run before its transform: invert, then scale down.
    let g = graph(1920, 1080, vec![media(1, vec![xform(&[("scale", Value::Float(50.0))]), eff("test.invert", &[])])]);
    let fxs = shoot(&mut e, &g, &s, 640, 360, "clip_effect_then_transform");
    sheet("nested_adjust_sheet", &[n, a, fxs]);
}

#[test]
fn transition_midpoint_through_project() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    // Two clips on V1 with a cross dissolve, resolved by razor-core.
    let mut p = Project::new("t");
    let seq = p.active_sequence.unwrap();
    let mut s = StillSources::default();
    let red: Vec<u8> = (0..64 * 64).flat_map(|_| [255u8, 0, 0, 255]).collect();
    let blue: Vec<u8> = (0..64 * 64).flat_map(|_| [0u8, 0, 255, 255]).collect();
    s.frames.insert(MediaId(901), e.up.upload(&e.gpu, &CpuFrame::rgba(64, 64, &red)).unwrap());
    s.frames.insert(MediaId(902), e.up.upload(&e.gpu, &CpuFrame::rgba(64, 64, &blue)).unwrap());
    let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
    let fx = p.intrinsic_effects(true, false);
    {
        let sq = p.sequence_mut(seq).unwrap();
        sq.settings.width = 640;
        sq.settings.height = 360;
        let t = sq.video_tracks.iter_mut().find(|t| t.id == v1).unwrap();
        for (i, m) in [901u64, 902].into_iter().enumerate() {
            t.items.push(Item {
                id: ItemId(1000 + i as u64),
                name: format!("c{i}"),
                start: Time::from_secs(2.0 * i as f64),
                duration: Time::from_secs(2.0),
                kind: ItemKind::Media { media: MediaId(m), source_in: Time::ZERO, speed: Speed::default(), stream: Stream::Video },
                effects: fx.clone(),
                enabled: true,
                link: None,
                group: None,
                label: Default::default(),
                markers: vec![],
            });
        }
    }
    p.add_transition(seq, v1, Time::from_secs(2.0), "razor.transition.cross_dissolve", Time::from_secs(1.0), TransitionAlign::Center).unwrap();
    let g = resolve_frame(&p, seq, Time::from_secs(2.0)).unwrap();
    assert!(matches!(g.layers[0].source, LayerSource::Transition { .. }));
    let shot = shoot(&mut e, &g, &s, 640, 360, "transition_mid");
    let c = shot.at(320, 180);
    assert!((c[0] as i32 - 128).abs() <= 3 && (c[2] as i32 - 128).abs() <= 3 && c[1] < 5, "half red half blue: {c:?}");
    let g = resolve_frame(&p, seq, Time::from_secs(1.6)).unwrap();
    let early = shoot(&mut e, &g, &s, 640, 360, "");
    assert!(early.at(320, 180)[0] > 190, "early in the dissolve is mostly red: {:?}", early.at(320, 180));
}

#[test]
fn bind_groups_stay_flat_during_playback() {
    let mut guard = env();
    let mut e: &mut Env = &mut guard;
    let s = card(&mut e);
    let mut st = style(90.0);
    st.stroke = Some((Rgba::BLACK, 6.0));
    let g = graph(1080, 1920, vec![media(1, vec![xform(&[("fit", Value::Choice("fill".into()))])]), title_layer(title("Steady", st, [0.5, 0.5]), 1.0, 3.0)]);
    for _ in 0..5 {
        let f = e.r.render(&g, &s, 540, 960, 0.5).unwrap();
        e.r.recycle(f);
    }
    let n = e.r.cached_bind_groups();
    for _ in 0..30 {
        let f = e.r.render(&g, &s, 540, 960, 0.5).unwrap();
        e.r.recycle(f);
    }
    assert_eq!(e.r.cached_bind_groups(), n, "no new bind groups per frame");
    assert_eq!(e.r.stats.text_misses, 0);
}

/// 1080x1920 reel: a full-bleed 1080p clip, two picture-in-picture 1080p clips (one rotated
/// and see-through), and a stroked, shadowed title. Prints CPU and GPU time per frame, with the
/// media frames stored as Rgba8Unorm (8-bit sources, the default) and as Rgba16Float (10-bit).
#[test]
fn perf_three_layers_and_a_title() {
    let mut guard = env();
    let e: &mut Env = &mut guard;
    let (w, h) = (1920u32, 1080u32);
    let mut st = style(110.0);
    st.stroke = Some((Rgba::BLACK, 8.0));
    st.shadow = Some(Shadow { color: Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.7 }, offset: [6.0, 8.0], blur: 14.0 });
    let g = graph(
        1080,
        1920,
        vec![
            media(10, vec![xform(&[("fit", Value::Choice("fill".into()))]), opac(100.0, "normal")]),
            media(11, vec![xform(&[("scale", Value::Float(60.0)), ("position", Value::Vec2([0.5, 0.3]))]), opac(100.0, "normal")]),
            media(12, vec![xform(&[("scale", Value::Float(45.0)), ("rotation", Value::Float(8.0)), ("position", Value::Vec2([0.55, 0.7]))]), opac(80.0, "normal")]),
            title_layer(title("GAME DAY", st, [0.5, 0.12]), 1.0, 3.0),
        ],
    );
    let mut results = Vec::new();
    for format in [wgpu::TextureFormat::Rgba8Unorm, razor_gpu::FRAME_FORMAT] {
        let mut s = StillSources::default();
        let mut upload_ms = Vec::new();
        for k in 0..3u64 {
            // Synthetic NV12 1080p frames.
            let mut y = vec![0u8; (w * h) as usize];
            for (i, v) in y.iter_mut().enumerate() {
                let (x, yy) = (i as u32 % w, i as u32 / w);
                *v = (16 + ((x / 8 + yy / 8 + k as u32 * 20) % 219)) as u8;
            }
            let uv = vec![128u8 + k as u8 * 20; (w * h / 2) as usize];
            let data = [y, uv].concat();
            let f = cpu_frame(&data, PixelFormat::Nv12, w, h);
            let out = e.r.media_frame(w, h, format);
            for _ in 0..3 {
                let t = std::time::Instant::now();
                e.up.upload_into(&e.gpu, &f, &out).unwrap();
                e.gpu.wait();
                upload_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            s.frames.insert(MediaId(10 + k), out);
        }
        let target = e.r.frame(1080, 1920);
        for _ in 0..10 {
            e.r.render_into(&g, &s, &target, 1.0).unwrap();
        }
        e.gpu.wait();
        let n = 120;
        let mut cpu = Vec::new();
        let mut total = Vec::new();
        for _ in 0..n {
            let t = std::time::Instant::now();
            e.r.render_into(&g, &s, &target, 1.0).unwrap();
            cpu.push(e.r.stats.cpu_ms);
            e.gpu.wait();
            total.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let t = std::time::Instant::now();
        for _ in 0..n {
            e.r.render_into(&g, &s, &target, 1.0).unwrap();
        }
        e.gpu.wait();
        let pipelined = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
        let med = |v: &mut Vec<f64>| {
            v.sort_by(|a, b| a.total_cmp(b));
            v[v.len() / 2]
        };
        let (c, tt) = (med(&mut cpu), med(&mut total));
        let p95 = total[total.len() * 95 / 100];
        eprintln!(
            "PERF {} media {format:?}: 1080x1920, 3 x 1080p layers + title: cpu record {c:.2} ms, render+wait median {tt:.2} ms (p95 {p95:.2}), pipelined {pipelined:.2} ms/frame, nv12 1080p upload+wait median {:.2} ms",
            e.gpu.describe(),
            med(&mut upload_ms)
        );
        if format == wgpu::TextureFormat::Rgba8Unorm {
            let px = e.r.read_rgba8(&target).unwrap();
            save_png(format!(r"{OUT}\perf_frame.png"), 1080, 1920, &px).unwrap();
        }
        e.r.recycle(target);
        for (_, f) in s.frames.drain() {
            e.r.recycle(f);
        }
        results.push(pipelined);
    }
    assert!(results.iter().all(|&p| p < 50.0), "pipelined frame times {results:?} ms");
}

#[test]
fn single_frame_fits_on_black() {
    let mut guard = env();
    let e: &mut Env = &mut guard;
    let s = card(e);
    let target = e.r.frame(360, 640);
    e.r.render_single_into(s.frames.get(&MediaId(1)), &target).unwrap();
    let px = e.r.read_rgba8(&target).unwrap();
    let shot = Shot { w: 360, h: 640, px };
    assert_eq!(shot.at(180, 20), [0, 0, 0, 255], "letterbox is black");
    assert!(shot.at(20, 320)[0] > 200, "the card's red bar fills the left of the middle: {:?}", shot.at(20, 320));
    e.r.render_single_into(None, &target).unwrap();
    assert_eq!(e.r.read_rgba8(&target).unwrap()[..4], [0, 0, 0, 255]);
    e.r.recycle(target);
}

#[test]
fn first_layer_blends_over_the_background() {
    let mut guard = env();
    let e: &mut Env = &mut guard;
    // Half-transparent red still stretched over the whole frame, on a blue-ish background:
    // the fast path (no read of the cleared frame) must match normal "over".
    let red: Vec<u8> = (0..32 * 32).flat_map(|_| [255u8, 0, 0, 128]).collect();
    let mut s = StillSources::default();
    s.frames.insert(MediaId(1), e.up.upload(&e.gpu, &CpuFrame::rgba(32, 32, &red)).unwrap());
    let mut g = graph(640, 360, vec![media(1, vec![xform(&[("fit", Value::Choice("stretch".into()))])])]);
    g.background = Rgba::rgb(0.2, 0.4, 0.6);
    let shot = shoot(e, &g, &s, 320, 180, "");
    let c = shot.at(160, 90);
    let a = 128.0 / 255.0;
    let want = [(1.0 * a + 0.2 * (1.0 - a)) * 255.0, (0.4 * (1.0 - a)) * 255.0, (0.6 * (1.0 - a)) * 255.0];
    for k in 0..3 {
        assert!((c[k] as f64 - want[k]).abs() <= 2.5, "pixel {c:?}, want {want:?}");
    }
    // Same picture through the normal path (a second, partial layer first breaks the fast path).
    let mut g2 = g.clone();
    g2.layers.insert(0, media(1, vec![xform(&[("scale", Value::Float(1.0)), ("position", Value::Vec2([0.02, 0.02]))])]));
    let shot2 = shoot(e, &g2, &s, 320, 180, "");
    assert_eq!(shot2.at(160, 90), c);
}
