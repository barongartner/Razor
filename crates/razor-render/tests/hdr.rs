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
//!
//! `synthetic_hlg_through_the_upload_path` runs anywhere: an HLG BT.2020 frame built here from
//! known signal values (black, grays, reference white, peak, primaries, skin), checked the
//! same way, and (with ffmpeg on PATH) wrapped losslessly in an HLG-tagged file so the probe,
//! `ClipColors` and decode half runs too.

mod common;

use razor_colorspace::{ColorSpace, ConversionParams, to_display};
use razor_core::{HdrMode, Project, Time};
use razor_media::{DecoderOptions, HwDecode, PixelLayout, VideoDecoder, VideoFrame};
use razor_render::*;
use std::path::{Path, PathBuf};

const CLIP: &str = r"F:\Space\Razor\TestMedia\hdr\iPhone HLG DV 8.4 1080p30.mov";
const HDR: &str = r"F:\Space\Razor\TestMedia\hdr";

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
    let out_dir = common::dir("hdr");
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

/// Known HLG signals (non-linear BT.2020 R'G'B', 0..1) for the synthetic frame, one patch each.
const PATCHES: [(&str, [f32; 3]); 8] = [
    ("black", [0.0, 0.0, 0.0]),
    ("50% gray", [0.5, 0.5, 0.5]),
    ("reference white (75%, 203 nits)", [0.75, 0.75, 0.75]),
    ("peak white", [1.0, 1.0, 1.0]),
    ("BT.2020 red", [0.75, 0.0, 0.0]),
    ("BT.2020 green", [0.0, 0.75, 0.0]),
    ("BT.2020 blue", [0.0, 0.0, 0.75]),
    ("skin", [0.62, 0.48, 0.40]),
];
const SW: u32 = 640;
const SH: u32 = 360;

/// The patch index under pixel (x, y): a 4 x 2 grid of 160 x 180 patches.
fn patch_at(x: u32, y: u32) -> usize {
    (y / 180 * 4 + x / 160) as usize
}

/// 10-bit limited-range BT.2020 4:2:0 code values (Y, Cb, Cr) for an R'G'B' signal.
fn ycbcr10(rgb: [f32; 3]) -> [u16; 3] {
    let (kr, kb) = (0.2627f32, 0.0593f32);
    let y = kr * rgb[0] + (1.0 - kr - kb) * rgb[1] + kb * rgb[2];
    let cb = (rgb[2] - y) / (2.0 * (1.0 - kb));
    let cr = (rgb[0] - y) / (2.0 * (1.0 - kr));
    [(64.0 + 876.0 * y).round() as u16, (512.0 + 896.0 * cb).round() as u16, (512.0 + 896.0 * cr).round() as u16]
}

/// The synthetic frame as yuv420p10le planes (Y, Cb, Cr back to back, as ffmpeg writes them).
fn synthetic_hlg_frame() -> Vec<u8> {
    let (cw, ch) = (SW / 2, SH / 2);
    let mut out = Vec::with_capacity(((SW * SH + 2 * cw * ch) * 2) as usize);
    for y in 0..SH {
        for x in 0..SW {
            out.extend(ycbcr10(PATCHES[patch_at(x, y)].1)[0].to_le_bytes());
        }
    }
    for c in 1..3 {
        for y in 0..ch {
            for x in 0..cw {
                out.extend(ycbcr10(PATCHES[patch_at(x * 2, y * 2)].1)[c].to_le_bytes());
            }
        }
    }
    out
}

fn yuv420p10_frame(raw: &[u8]) -> CpuFrame<'_> {
    let (luma, chroma) = ((SW * SH * 2) as usize, (SW / 2 * SH / 2 * 2) as usize);
    CpuFrame {
        format: PixelFormat::Yuv420p10,
        width: SW,
        height: SH,
        planes: [&raw[..luma], &raw[luma..luma + chroma], &raw[luma + chroma..luma + 2 * chroma]],
        strides: [SW as usize * 2, SW as usize, SW as usize],
        matrix: ColorMatrix::Bt2020,
        full_range: false,
        transfer: Transfer::Hlg,
        rotation: Rotation::R0,
    }
}

fn to8(c: [f32; 3]) -> [u8; 3] {
    c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

#[test]
fn synthetic_hlg_through_the_upload_path() {
    let out_dir = common::dir("hdr");
    let gpu = razor_gpu::open(None).expect("gpu");
    eprintln!("GPU: {}", gpu.describe());
    let mut r = Renderer::new(&gpu);
    let mut up = Uploader::new(&gpu);
    let raw = synthetic_hlg_frame();
    let f = yuv420p10_frame(&raw);
    let hlg = razor_colorspace::conversion_for(&ColorSpace::BT2100_HLG, &ColorSpace::REC709);
    assert_eq!(Uploader::default_conversion(&f), hlg, "untagged-primaries HLG frames default to BT.2100");

    let frame = up.upload_with(&gpu, &f, &hlg).unwrap();
    assert_eq!(frame.texture.format(), razor_gpu::FRAME_FORMAT);
    let gpu_px = r.read_rgba8(&frame).unwrap();
    save_png(out_dir.join("Synthetic HLG GPU.png"), SW, SH, &gpu_px).unwrap();

    // Every pixel against the CPU reference (same decode, razor-colorspace's to_display).
    let (kr, kb) = ColorMatrix::Bt2020.coeffs();
    let cpu_px: Vec<u8> = decode_like_shader(&f, kr, kb).into_iter().flat_map(|rgb| to8(to_display(rgb, &hlg)).into_iter().chain([255u8])).collect();
    let s = stats(&gpu_px, &cpu_px);
    eprintln!("synthetic HLG: GPU vs CPU to_display: max {}/255, mean {:.4}", s.max, s.mean);
    assert!(s.max < 2, "GPU drifts from to_display by {}/255", s.max);

    // Patch centers against the known signals (before quantizing to 10 bits).
    let mut got = Vec::new();
    for (i, (name, sig)) in PATCHES.iter().enumerate() {
        let (x, y) = ((i as u32 % 4) * 160 + 80, (i as u32 / 4) * 180 + 90);
        let o = ((y * SW + x) * 4) as usize;
        let px = [gpu_px[o], gpu_px[o + 1], gpu_px[o + 2]];
        let want = to8(to_display(*sig, &hlg));
        eprintln!("{name}: HLG {sig:?} -> GPU {px:?}, to_display {want:?}");
        for c in 0..3 {
            assert!((px[c] as i32 - want[c] as i32).abs() <= 2, "{name}: GPU {px:?} vs {want:?}");
        }
        got.push(px);
    }
    let neutral = |p: [u8; 3]| p.iter().max().unwrap() - p.iter().min().unwrap() <= 1;
    // Black stays black; grays stay neutral and keep their order.
    assert!(got[0].iter().all(|&c| c <= 1), "black: {:?}", got[0]);
    for i in 1..4 {
        assert!(neutral(got[i]), "{}: {:?} is not neutral", PATCHES[i].0, got[i]);
        assert!(got[i][1] > got[i - 1][1], "{} is not brighter than {}", PATCHES[i].0, PATCHES[i - 1].0);
    }
    // BT.2408: HDR reference white sits a little under SDR white (about 90%), the 1000 nit
    // peak at white.
    assert!((200..=240).contains(&got[2][1]), "reference white: {:?}", got[2]);
    assert!(got[3][1] >= 250, "peak: {:?}", got[3]);
    // Primaries keep their hue: the right channel dominates.
    for (i, c) in [(4, 0), (5, 1), (6, 2)] {
        let p = got[i];
        assert!((0..3).filter(|&k| k != c).all(|k| p[c] > p[k] + 60), "{}: {p:?}", PATCHES[i].0);
    }
    // Skin stays warm: R > G > B.
    assert!(got[7][0] > got[7][1] && got[7][1] > got[7][2], "skin: {:?}", got[7]);

    // The identity path decodes without touching the color.
    let plain = up.upload_with(&gpu, &f, &ConversionParams::identity()).unwrap();
    let px = r.read_rgba8(&plain).unwrap();
    let want: Vec<u8> = decode_like_shader(&f, kr, kb).into_iter().flat_map(|c| to8(c).into_iter().chain([255u8])).collect();
    assert!(stats(&px, &want).max <= 1, "identity path changed the pixels");

    // The same frame as an HLG-tagged file (FFV1, lossless): probe, project, ClipColors and
    // razor-media's decode must end on the same uniforms and samples.
    if !common::have_ffmpeg() {
        eprintln!("ffmpeg not on PATH: skipping the file half");
        return;
    }
    let yuv = out_dir.join("Synthetic HLG.yuv");
    let mkv = out_dir.join("Synthetic HLG.mkv");
    std::fs::write(&yuv, &raw).unwrap();
    #[rustfmt::skip]
    common::ffmpeg(&[
        "-f", "rawvideo", "-pix_fmt", "yuv420p10le", "-s", "640x360", "-r", "30",
        "-color_primaries", "bt2020", "-color_trc", "arib-std-b67", "-colorspace", "bt2020nc", "-color_range", "tv",
        "-i", yuv.to_str().unwrap(), "-c:v", "ffv1", "-frames:v", "1", mkv.to_str().unwrap(),
    ]);
    let info = razor_media::probe(&mkv).unwrap();
    let mut project = Project::new("hdr");
    let seq = project.active_sequence.unwrap();
    let media = project.import_media(mkv.to_str().unwrap(), info, None).unwrap();
    let mut colors = ClipColors::new();
    let params = colors.params(&project, seq, media, false);
    assert_eq!(params, hlg, "the tags read as BT.2100 HLG");
    assert!(colors.params(&project, seq, media, true).is_identity(), "proxies are never tone mapped twice");
    project.set_media_hdr_mode(&[media], HdrMode::Clip).unwrap();
    project.revision += 1;
    assert_eq!(colors.params(&project, seq, media, false).mode[1], razor_colorspace::params::curve::CLIP);

    let mut dec = VideoDecoder::open(&mkv, &DecoderOptions { hw: HwDecode::Off, threads: 1, ..Default::default() }).unwrap();
    let vf = dec.next_frame().unwrap().expect("a frame");
    assert_eq!(vf.color.transfer, razor_media::Transfer::Hlg);
    let df = cpu_frame(&vf);
    assert_eq!((df.format, df.width, df.height, df.matrix, df.full_range), (f.format, SW, SH, ColorMatrix::Bt2020, false));
    for p in 0..3 {
        let (pw, ph) = f.format.plane_size(p, SW, SH);
        let row = pw as usize * 2;
        for y in 0..ph as usize {
            assert_eq!(&df.planes[p][y * df.strides[p]..y * df.strides[p] + row], &f.planes[p][y * f.strides[p]..y * f.strides[p] + row], "plane {p} row {y}");
        }
    }
    let file_px = r.read_rgba8(&up.upload_with(&gpu, &df, &params).unwrap()).unwrap();
    assert_eq!(stats(&file_px, &gpu_px).max, 0, "decoded file and synthetic planes upload the same");
}
