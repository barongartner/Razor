//! HDR on Baron's own iPhone 17 clip (HLG, BT.2020, 10-bit HEVC, Dolby Vision 8.4), end to
//! end: razor-media decodes it, `ClipColors` picks the clip's conversion from the project,
//! razor-render uploads it on the GPU (the R7 over Vulkan), and the result is compared with
//!
//! 1. razor-colorspace's CPU `to_display` on the very same decoded samples, with the shader's
//!    chroma interpolation redone on the CPU: every pixel within 2/255;
//! 2. the proof PNGs the colorspace work made from ffmpeg's dumps of the same frames
//!    (`F:\Space\Razor\TestMedia\hdr\proof\Frame At Ns Razor.png`, nearest chroma), which
//!    differ only where chroma interpolation does (color edges).
//!
//! Writes `F:\Space\Razor\TestMedia\render\hdr\Frame At Ns GPU.png` and a sheet per frame
//! (GPU | proof on top, the difference x16 and the CPU reference difference x64 below). Look
//! at them. Skips when the clip isn't there.

use razor_colorspace::{ColorSpace, ConversionParams, to_display};
use razor_core::{HdrMode, Project, Time};
use razor_media::{DecoderOptions, HwDecode, PixelLayout, VideoDecoder, VideoFrame};
use razor_render::*;
use std::path::{Path, PathBuf};

const CLIP: &str = r"F:\Space\Razor\TestMedia\hdr\iPhone HLG DV 8.4 1080p30.mov";
const HDR: &str = r"F:\Space\Razor\TestMedia\hdr";
const OUT: &str = r"F:\Space\Razor\TestMedia\render\hdr";

/// razor-media's frame as razor-render's `CpuFrame` (field for field, no copy).
fn cpu_frame(f: &VideoFrame) -> CpuFrame<'_> {
    let format = match (f.layout, f.bit_depth) {
        (PixelLayout::Yuv420p, _) => PixelFormat::Yuv420p,
        (PixelLayout::Yuv422p, _) => PixelFormat::Yuv422p,
        (PixelLayout::Yuv444p, _) => PixelFormat::Yuv444p,
        (PixelLayout::Yuv420p16, 10) => PixelFormat::Yuv420p10,
        (PixelLayout::Yuv422p16, 10) => PixelFormat::Yuv422p10,
        (PixelLayout::Yuv444p16, 10) => PixelFormat::Yuv444p10,
        (PixelLayout::Nv12, _) => PixelFormat::Nv12,
        (PixelLayout::P010, _) => PixelFormat::P010,
        (PixelLayout::Rgba, _) => PixelFormat::Rgba,
        (PixelLayout::Bgra, _) => PixelFormat::Bgra,
        (PixelLayout::Gray, _) => PixelFormat::Gray,
        other => panic!("no upload format for {other:?}"),
    };
    let mut planes: [&[u8]; 3] = [&[], &[], &[]];
    let mut strides = [0usize; 3];
    for i in 0..f.plane_count() {
        let p = f.plane(i);
        planes[i] = p.data;
        strides[i] = p.stride;
    }
    CpuFrame {
        format,
        width: f.width,
        height: f.height,
        planes,
        strides,
        matrix: match f.color.matrix {
            razor_media::Matrix::Bt601 => ColorMatrix::Bt601,
            razor_media::Matrix::Bt2020Ncl => ColorMatrix::Bt2020,
            _ => ColorMatrix::Bt709,
        },
        full_range: f.color.full_range,
        transfer: match f.color.transfer {
            razor_media::Transfer::Hlg => Transfer::Hlg,
            razor_media::Transfer::Pq => Transfer::Pq,
            _ => Transfer::Sdr,
        },
        rotation: Rotation::from_degrees(f.rotation),
    }
}

/// The convert shader's decode on the CPU for 10-bit limited-range 4:2:0 (three planes):
/// chroma co-sited horizontally and centered vertically, bilinear, clamped at the edges.
fn decode_like_shader(f: &CpuFrame, kr: f32, kb: f32) -> Vec<[f32; 3]> {
    let (w, h) = (f.width as usize, f.height as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let s = |p: usize, x: usize, y: usize| -> f32 {
        let o = y * f.strides[p] + x * 2;
        u16::from_le_bytes([f.planes[p][o], f.planes[p][o + 1]]) as f32
    };
    let c = |x: i32, y: i32| -> [f32; 2] {
        let (x, y) = (x.clamp(0, cw as i32 - 1) as usize, y.clamp(0, ch as i32 - 1) as usize);
        [s(1, x, y), s(2, x, y)]
    };
    let k = 4.0f32;
    let kg = 1.0 - kr - kb;
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let cx = x as f32 / 2.0;
            let cy = (y as f32 - 0.5) / 2.0;
            let (x0, y0) = (cx.floor(), cy.floor());
            let (fx, fy) = (cx - x0, cy - y0);
            let (x0, y0) = (x0 as i32, y0 as i32);
            let (a, b, cc, e) = (c(x0, y0), c(x0 + 1, y0), c(x0, y0 + 1), c(x0 + 1, y0 + 1));
            let lerp = |p: f32, q: f32, t: f32| p + (q - p) * t;
            let uv = [0, 1].map(|i| lerp(lerp(a[i], b[i], fx), lerp(cc[i], e[i], fx), fy));
            let yn = (s(0, x, y) - 16.0 * k) / (219.0 * k);
            let cb = (uv[0] - 128.0 * k) / (224.0 * k);
            let cr = (uv[1] - 128.0 * k) / (224.0 * k);
            let r = yn + 2.0 * (1.0 - kr) * cr;
            let bl = yn + 2.0 * (1.0 - kb) * cb;
            let g = (yn - kr * r - kb * bl) / kg;
            out.push([r, g, bl]);
        }
    }
    out
}

fn load_rgb(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let img = image::open(path).ok()?.to_rgba8();
    Some((img.width(), img.height(), img.into_raw()))
}

/// Half-size box downscale of RGBA8.
fn half(w: u32, h: u32, px: &[u8]) -> Vec<u8> {
    let (hw, hh) = (w / 2, h / 2);
    let mut out = vec![0u8; (hw * hh * 4) as usize];
    for y in 0..hh {
        for x in 0..hw {
            for c in 0..4 {
                let mut s = 0u32;
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    s += px[(((y * 2 + dy) * w + x * 2 + dx) * 4 + c) as usize] as u32;
                }
                out[((y * hw + x) * 4 + c) as usize] = ((s + 2) / 4) as u8;
            }
        }
    }
    out
}

fn blit(dst: &mut [u8], dw: u32, src: &[u8], sw: u32, sh: u32, x0: u32, y0: u32) {
    for y in 0..sh {
        let s = &src[(y * sw * 4) as usize..((y + 1) * sw * 4) as usize];
        let d = (((y0 + y) * dw + x0) * 4) as usize;
        dst[d..d + s.len()].copy_from_slice(s);
    }
}

/// |a - b| per channel times `gain`, as an image.
fn diff_img(a: &[u8], b: &[u8], gain: f32) -> Vec<u8> {
    a.chunks(4).zip(b.chunks(4)).flat_map(|(p, q)| [0, 1, 2].map(|c| ((p[c] as f32 - q[c] as f32).abs() * gain).min(255.0) as u8).into_iter().chain([255u8])).collect()
}

struct Stats {
    max: u8,
    mean: f64,
    p99: u8,
    over1: f64,
}

fn stats(a: &[u8], b: &[u8]) -> Stats {
    let mut hist = [0u64; 256];
    let mut sum = 0u64;
    let mut n = 0u64;
    for (p, q) in a.chunks(4).zip(b.chunks(4)) {
        for c in 0..3 {
            let d = (p[c] as i32 - q[c] as i32).unsigned_abs() as usize;
            hist[d] += 1;
            sum += d as u64;
            n += 1;
        }
    }
    let mut acc = 0u64;
    let mut p99 = 0u8;
    for (d, k) in hist.iter().enumerate() {
        acc += k;
        if acc as f64 >= n as f64 * 0.99 {
            p99 = d as u8;
            break;
        }
    }
    let max = hist.iter().rposition(|k| *k > 0).unwrap_or(0) as u8;
    let over1: u64 = hist[2..].iter().sum();
    Stats { max, mean: sum as f64 / n as f64, p99, over1: over1 as f64 / n as f64 * 100.0 }
}

#[test]
fn iphone_hlg_through_the_upload_path() {
    if !Path::new(CLIP).is_file() {
        eprintln!("{CLIP} missing, skipping");
        return;
    }
    let out_dir = PathBuf::from(OUT);
    std::fs::create_dir_all(&out_dir).unwrap();
    let gpu = razor_gpu::open(None).expect("gpu");
    eprintln!("GPU: {}", gpu.describe());
    let mut r = Renderer::new(&gpu);
    let mut up = Uploader::new(&gpu);

    // The clip in a project, the way the app holds it.
    let info = razor_media::probe(Path::new(CLIP)).unwrap();
    let mut project = Project::new("hdr");
    let seq = project.active_sequence.unwrap();
    let media = project.import_media(CLIP, info, None).unwrap();
    let mut colors = ClipColors::new();
    let params = colors.params(&project, seq, media, false);
    assert_eq!(params, razor_colorspace::conversion_for(&ColorSpace::BT2100_HLG, &ColorSpace::REC709), "tags read as BT.2100 HLG with Razor's defaults");
    assert!(!params.is_identity());
    // Proxies are already Rec.709: identity, so they're never tone mapped twice.
    assert!(colors.params(&project, seq, media, true).is_identity());
    // The clip's override reaches the uniforms once the revision moves.
    project.set_media_hdr_mode(&[media], HdrMode::Clip).unwrap();
    project.revision += 1;
    let clipped = colors.params(&project, seq, media, false);
    assert_eq!(clipped.mode[1], razor_colorspace::params::curve::CLIP);
    project.set_media_hdr_mode(&[media], HdrMode::Auto).unwrap();
    project.revision += 1;
    assert_eq!(colors.params(&project, seq, media, false), params);

    let mut dec = VideoDecoder::open(Path::new(CLIP), &DecoderOptions { hw: HwDecode::Off, threads: 4, ..Default::default() }).unwrap();
    let mut worst_cpu = 0u8;
    for secs in [1u32, 5, 9] {
        let label = format!("Frame At {secs}s");
        let vf = dec.seek_to(Time::from_secs(secs as f64)).unwrap();
        assert_eq!(vf.color.transfer, razor_media::Transfer::Hlg);
        let f = cpu_frame(&vf);
        assert_eq!((f.format, f.width, f.height), (PixelFormat::Yuv420p10, 1920, 1080));

        // Same picture as the ffmpeg dump the proof PNGs came from?
        let dump = PathBuf::from(HDR).join("frames").join(format!("{label} 1920x1080.yuv"));
        let same_frame = std::fs::read(&dump).ok().map(|raw| {
            let mut diff = 0u64;
            for y in 0..1080usize {
                let row = &f.planes[0][y * f.strides[0]..y * f.strides[0] + 3840];
                let want = &raw[y * 3840..(y + 1) * 3840];
                diff += row.iter().zip(want).filter(|(a, b)| a != b).count() as u64;
            }
            diff
        });
        eprintln!("{label}: pts {:?}, luma bytes differing from the ffmpeg dump: {same_frame:?}", vf.pts);

        // GPU.
        let t0 = std::time::Instant::now();
        let frame = up.upload_with(&gpu, &f, &params).unwrap();
        gpu.wait();
        let up_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(frame.texture.format(), razor_gpu::FRAME_FORMAT);
        let gpu_px = r.read_rgba8(&frame).unwrap();
        save_png(out_dir.join(format!("{label} GPU.png")), 1920, 1080, &gpu_px).unwrap();

        // CPU: same samples, same chroma interpolation, razor-colorspace's to_display.
        let (kr, kb) = ColorMatrix::Bt2020.coeffs();
        let cpu_px: Vec<u8> = decode_like_shader(&f, kr, kb)
            .into_iter()
            .flat_map(|rgb| to_display(rgb, &params).map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8).into_iter().chain([255u8]))
            .collect();
        let sc = stats(&gpu_px, &cpu_px);
        worst_cpu = worst_cpu.max(sc.max);
        eprintln!("{label}: GPU vs CPU to_display: max {}/255, mean {:.4}, p99 {}, {:.4}% of samples off by 2 or more (upload {up_ms:.1} ms)", sc.max, sc.mean, sc.p99, sc.over1);

        // Proof PNG (nearest chroma from ffmpeg's dump).
        let proof = PathBuf::from(HDR).join("proof").join(format!("{label} Razor.png"));
        let (pw, ph, proof_px) = load_rgb(&proof).unwrap_or_else(|| panic!("{} missing", proof.display()));
        assert_eq!((pw, ph), (1920, 1080));
        let sp = stats(&gpu_px, &proof_px);
        eprintln!("{label}: GPU vs proof PNG: max {}/255, mean {:.4}, p99 {}, {:.3}% off by 2 or more", sp.max, sp.mean, sp.p99, sp.over1);

        // Sheet: GPU | proof, then |GPU - proof| x16 | |GPU - CPU| x64, at half size.
        let (hw, hh) = (960u32, 540u32);
        let mut sheet = vec![0u8; (hw * 2 * hh * 2 * 4) as usize];
        blit(&mut sheet, hw * 2, &half(1920, 1080, &gpu_px), hw, hh, 0, 0);
        blit(&mut sheet, hw * 2, &half(1920, 1080, &proof_px), hw, hh, hw, 0);
        blit(&mut sheet, hw * 2, &half(1920, 1080, &diff_img(&gpu_px, &proof_px, 16.0)), hw, hh, 0, hh);
        blit(&mut sheet, hw * 2, &half(1920, 1080, &diff_img(&gpu_px, &cpu_px, 64.0)), hw, hh, hw, hh);
        save_png(out_dir.join(format!("{label} Sheet.png")), hw * 2, hh * 2, &sheet).unwrap();

        assert!(sc.max < 2, "{label}: GPU drifts from to_display by {}/255", sc.max);
        // Against the proof only chroma siting differs: small on average, edges only.
        assert!(sp.mean < 0.6 && sp.p99 <= 3, "{label}: GPU vs proof mean {} p99 {}", sp.mean, sp.p99);
    }
    eprintln!("worst GPU vs CPU over three frames: {worst_cpu}/255");

    // A plain SDR proxy frame through the identity path is untouched: the convert pass has no
    // color code in it (fs_plain) and the pixels match the no-conversion decode exactly.
    let sdr = ConversionParams::identity();
    let vf = dec.seek_to(Time::from_secs(1.0)).unwrap();
    let f = cpu_frame(&vf);
    let plain = up.upload_with(&gpu, &f, &sdr).unwrap();
    let px = r.read_rgba8(&plain).unwrap();
    let (kr, kb) = ColorMatrix::Bt2020.coeffs();
    let want: Vec<u8> = decode_like_shader(&f, kr, kb).into_iter().flat_map(|c| c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8).into_iter().chain([255u8])).collect();
    let s = stats(&px, &want);
    eprintln!("identity path vs plain decode: max {}/255", s.max);
    assert!(s.max <= 1);
}
