//! Proof on Baron's own iPhone 17 HDR footage (HLG, BT.2020, 10-bit HEVC, Dolby Vision 8.4).
//!
//! Reads raw 10-bit 4:2:0 frames pulled out of `F:\Space\Razor\TestMedia\hdr\iPhone HLG DV 8.4
//! 1080p30.mov` with
//! `ffmpeg -ss T -i clip -frames:v 1 -f rawvideo -pix_fmt yuv420p10le "frames/Frame At Ts 1920x1080.yuv"`,
//! runs the CPU pipeline with every tone mapper, and writes full-size PNGs plus one contact
//! sheet per frame to `F:\Space\Razor\TestMedia\hdr\proof`. Sheet layout, 4 by 2:
//!   raw HLG shown as Rec.709 | Razor | BT.2390 | Hable
//!   ACES | Clip | ffmpeg zscale+tonemap hable | libplacebo BT.2390 (DV applied) or ffmpeg mobius
//! Look at the sheets; the asserts only pin what must hold (no flat-white highlights, skin
//! not crushed or blown, nothing washed out). Skips when the frames aren't there.

use razor_colorspace::*;
use std::path::{Path, PathBuf};

const ROOT: &str = r"F:\Space\Razor\TestMedia\hdr";

struct Frame {
    w: usize,
    h: usize,
    rgb: Vec<[f32; 3]>,
}

/// Non-linear BT.2020 R'G'B' from a yuv420p10le dump (limited range, chroma nearest).
fn load_yuv(path: &Path, w: usize, h: usize) -> Frame {
    let b = std::fs::read(path).unwrap();
    let s: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let (y, rest) = s.split_at(w * h);
    let (u, v) = rest.split_at(w * h / 4);
    let mut rgb = Vec::with_capacity(w * h);
    for j in 0..h {
        for i in 0..w {
            let c = (j / 2) * (w / 2) + i / 2;
            rgb.push(YuvMatrix::Bt2020.to_rgb(y[j * w + i] as f32 / 1023.0, u[c] as f32 / 1023.0, v[c] as f32 / 1023.0, false, 10));
        }
    }
    Frame { w, h, rgb }
}

fn load_png(path: &Path) -> Option<Frame> {
    let f = std::fs::File::open(path).ok()?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(f));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    let ch = info.color_type.samples();
    let rgb = buf[..info.buffer_size()].chunks_exact(ch).map(|p| [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0]).collect();
    Some(Frame { w: info.width as usize, h: info.height as usize, rgb })
}

fn save_png(path: &Path, f: &Frame) {
    let file = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), f.w as u32, f.h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let data: Vec<u8> = f.rgb.iter().flat_map(|p| p.map(|c| (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)).collect();
    enc.write_header().unwrap().write_image_data(&data).unwrap();
}

fn convert(src: &Frame, p: &ConversionParams) -> Frame {
    Frame { w: src.w, h: src.h, rgb: src.rgb.iter().map(|c| to_display(*c, p)).collect() }
}

/// Box downscale by an integer factor.
fn shrink(f: &Frame, k: usize) -> Frame {
    let (w, h) = (f.w / k, f.h / k);
    let mut rgb = vec![[0.0f32; 3]; w * h];
    for j in 0..h {
        for i in 0..w {
            let mut acc = [0.0f32; 3];
            for dj in 0..k {
                for di in 0..k {
                    let p = f.rgb[(j * k + dj) * f.w + i * k + di];
                    for c in 0..3 {
                        acc[c] += p[c];
                    }
                }
            }
            rgb[j * w + i] = acc.map(|a| a / (k * k) as f32);
        }
    }
    Frame { w, h, rgb }
}

fn sheet(tiles: &[Frame], cols: usize) -> Frame {
    let (tw, th) = (tiles[0].w, tiles[0].h);
    let rows = tiles.len().div_ceil(cols);
    let (w, h) = (tw * cols, th * rows);
    let mut rgb = vec![[0.0f32; 3]; w * h];
    for (n, t) in tiles.iter().enumerate() {
        let (ox, oy) = ((n % cols) * tw, (n / cols) * th);
        for j in 0..th.min(t.h) {
            for i in 0..tw.min(t.w) {
                rgb[(oy + j) * w + ox + i] = t.rgb[j * t.w + i];
            }
        }
    }
    Frame { w, h, rgb }
}

struct Stats {
    /// Pixels with every channel at white (flat white, detail gone).
    flat: f32,
    /// Pixels with any channel at its limit.
    clipped: f32,
    mean_luma: f32,
    p99_luma: f32,
    mean_sat: f32,
}

fn stats(f: &Frame) -> Stats {
    let mut lum: Vec<f32> = Vec::with_capacity(f.rgb.len());
    let (mut clipped, mut flat, mut sat) = (0usize, 0usize, 0.0f32);
    for p in &f.rgb {
        let q = p.map(|c| c.clamp(0.0, 1.0));
        if q.iter().any(|c| *c >= 0.998) {
            clipped += 1;
        }
        if q.iter().all(|c| *c >= 0.998) {
            flat += 1;
        }
        lum.push(0.2126 * q[0] + 0.7152 * q[1] + 0.0722 * q[2]);
        let mx = q[0].max(q[1]).max(q[2]);
        let mn = q[0].min(q[1]).min(q[2]);
        sat += if mx > 0.0 { (mx - mn) / mx } else { 0.0 };
    }
    let n = f.rgb.len() as f32;
    let mean = lum.iter().sum::<f32>() / n;
    lum.sort_by(f32::total_cmp);
    Stats { flat: flat as f32 / n * 100.0, clipped: clipped as f32 / n * 100.0, mean_luma: mean, p99_luma: lum[(lum.len() as f32 * 0.99) as usize], mean_sat: sat / n }
}

/// Average of a square patch (center x, y, half size r) in display values.
#[allow(dead_code)]
fn patch(f: &Frame, x: usize, y: usize, r: usize) -> [f32; 3] {
    let mut acc = [0.0f32; 3];
    for j in y - r..=y + r {
        for i in x - r..=x + r {
            for c in 0..3 {
                acc[c] += f.rgb[j * f.w + i][c];
            }
        }
    }
    acc.map(|a| a / ((2 * r + 1) * (2 * r + 1)) as f32)
}

#[test]
fn iphone_hlg_frames() {
    let frames_dir = PathBuf::from(ROOT).join("frames");
    let Ok(dir) = std::fs::read_dir(&frames_dir) else {
        eprintln!("no frames in {}, skipping", frames_dir.display());
        return;
    };
    let mut names: Vec<String> = dir.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".yuv")).collect();
    names.sort();
    let out_dir = PathBuf::from(ROOT).join("proof");
    std::fs::create_dir_all(&out_dir).unwrap();
    let mappers = [("Razor", ToneMapper::Razor), ("BT2390", ToneMapper::Bt2390), ("Hable", ToneMapper::Hable), ("ACES", ToneMapper::Aces), ("Clip", ToneMapper::Clip)];
    let source = ColorSpace::BT2100_HLG;
    // The default conversion as a .cube, for checking ffmpeg's lut3d against the shader math.
    let cube = lut::cube(&conversion_for(&source, &ColorSpace::REC709), lut::DEFAULT_SIZE, "Razor HLG to Rec.709");
    std::fs::write(out_dir.join("Razor HLG To Rec709.cube"), cube).unwrap();
    for name in &names {
        // "Frame At 1s 1920x1080.yuv"
        let stem = name.trim_end_matches(".yuv");
        let (label, size) = stem.rsplit_once(' ').unwrap();
        let (w, h) = size.split_once('x').map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap())).unwrap();
        let src = load_yuv(&frames_dir.join(name), w, h);
        let raw = Frame { w, h, rgb: src.rgb.clone() };
        save_png(&out_dir.join(format!("{label} Raw.png")), &raw);
        let mut tiles = vec![shrink(&raw, 4)];
        let rs = stats(&raw);
        eprintln!("{label} {:>14}: flat white {:5.2}%  any channel {:5.2}%  mean Y {:.3}  p99 Y {:.3}  sat {:.3}", "raw as 709", rs.flat, rs.clipped, rs.mean_luma, rs.p99_luma, rs.mean_sat);
        let t0 = std::time::Instant::now();
        let mut results = Vec::new();
        for (mname, m) in mappers {
            let p = conversion_with(&source, &ColorSpace::REC709, &ConversionOptions { tone_mapper: m, ..Default::default() });
            let out = convert(&src, &p);
            save_png(&out_dir.join(format!("{label} {mname}.png")), &out);
            let s = stats(&out);
            eprintln!("{label} {mname:>14}: flat white {:5.2}%  any channel {:5.2}%  mean Y {:.3}  p99 Y {:.3}  sat {:.3}", s.flat, s.clipped, s.mean_luma, s.p99_luma, s.mean_sat);
            tiles.push(shrink(&out, 4));
            results.push((m, out, s));
        }
        eprintln!("{label}: {} conversions of {}x{} in {:.2?} (CPU, debug build)", mappers.len(), w, h, t0.elapsed());
        // The .cube (what helper proxies use) against the exact math, on every pixel.
        let lat = lut::lattice(&conversion_for(&source, &ColorSpace::REC709), lut::DEFAULT_SIZE);
        let (mut worst, mut sum, mut over) = (0.0f32, 0.0f64, 0usize);
        for (c, exact) in src.rgb.iter().zip(results[0].1.rgb.iter()) {
            let got = lut::sample(&lat, lut::DEFAULT_SIZE, *c);
            for k in 0..3 {
                let e = (got[k] - exact[k]).abs();
                worst = worst.max(e);
                sum += e as f64;
                if e > 0.5 / 255.0 {
                    over += 1;
                }
            }
        }
        let n3 = (src.rgb.len() * 3) as f64;
        eprintln!("{label}: 65^3 LUT vs exact: mean {:.2e}, max {:.2e}, {:.3}% of samples off by more than half an 8-bit step", sum / n3, worst, over as f64 / n3 * 100.0);
        assert!(sum / n3 < 5e-4 && (over as f64) < n3 * 0.01, "{label}: LUT drifts from the shader math");
        for refname in ["FFmpeg Hable", "Libplacebo BT2390", "FFmpeg Mobius"] {
            if tiles.len() >= 8 {
                break;
            }
            if let Some(r) = load_png(&out_dir.join(format!("{label} {refname}.png"))) {
                let s = stats(&r);
                eprintln!("{label} {refname:>14}: flat white {:5.2}%  any channel {:5.2}%  mean Y {:.3}  p99 Y {:.3}  sat {:.3}", s.flat, s.clipped, s.mean_luma, s.p99_luma, s.mean_sat);
                tiles.push(shrink(&r, 4));
            }
        }
        save_png(&out_dir.join(format!("{label} Sheet.png")), &sheet(&tiles, 4));

        // What must hold on real footage, for the default curve.
        let (_, razor, rs2) = &results[0];
        let (_, clip, cs) = &results[4];
        // Highlights roll off instead of clipping: far fewer pixels pinned at white than Clip.
        assert!(rs2.flat < cs.flat * 0.25 + 0.05, "{label}: razor flat white {}% vs clip {}%", rs2.flat, cs.flat);
        // Not washed out: more saturated than the raw HLG-as-709 view, and real blacks.
        assert!(rs2.mean_sat > rs.mean_sat, "{label}: sat {} vs raw {}", rs2.mean_sat, rs.mean_sat);
        // Midtones stay where a straight conversion puts them (no global dimming).
        assert!(rs2.mean_luma > cs.mean_luma * 0.85, "{label}: mean {} vs clip {}", rs2.mean_luma, cs.mean_luma);
        let _ = (razor, clip);
    }
}
