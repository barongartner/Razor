//! An HDR proxy made for real: a small HLG BT.2020 clip built here from known signal values
//! (FFV1, lossless), `proxy_args` run through the ffmpeg CLI with the `proxy_lut` written next to
//! it, then the proxy probed and decoded. It must be 8-bit, tagged BT.709 (never HLG), and its
//! pixels must be razor-colorspace's `to_display` of the source signals, the same picture the
//! editor shows for the original. Skips when ffmpeg isn't on PATH.
//!
//! The folder has a comma, a space and an apostrophe in its name, so the LUT path goes through
//! ffmpeg's filtergraph escaping.

use razor_colorspace::{ColorSpace, YuvMatrix, to_display};
use razor_media::{DecoderOptions, HwDecode, PixelLayout, VideoDecoder};
use std::path::Path;
use std::process::Command;

/// HLG R'G'B' signals, one 32 x 32 patch each on a 64 x 64 frame.
const PATCHES: [[f32; 3]; 4] = [[0.75, 0.75, 0.75], [0.62, 0.48, 0.40], [0.75, 0.0, 0.0], [0.2, 0.6, 0.9]];

fn ycbcr10(rgb: [f32; 3]) -> [u16; 3] {
    let (kr, kb) = (0.2627f32, 0.0593f32);
    let y = kr * rgb[0] + (1.0 - kr - kb) * rgb[1] + kb * rgb[2];
    let cb = (rgb[2] - y) / (2.0 * (1.0 - kb));
    let cr = (rgb[0] - y) / (2.0 * (1.0 - kr));
    [(64.0 + 876.0 * y).round() as u16, (512.0 + 896.0 * cb).round() as u16, (512.0 + 896.0 * cr).round() as u16]
}

fn patch(x: u32, y: u32) -> usize {
    (y / 32 * 2 + x / 32) as usize
}

fn ffmpeg(args: &[&str]) {
    let o = Command::new("ffmpeg").args(["-nostdin", "-v", "error", "-y"]).args(args).stdin(std::process::Stdio::null()).output().expect("ffmpeg");
    assert!(o.status.success(), "ffmpeg {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn hlg_proxy_is_tone_mapped_sdr_tagged_bt709() {
    if !Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success()) {
        eprintln!("ffmpeg not on PATH, skipping");
        return;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("proxy hdr, Baron's");
    std::fs::create_dir_all(&dir).unwrap();

    // Three frames of the patch picture, yuv420p10le, then an HLG-tagged FFV1 file.
    let mut frame = Vec::new();
    for y in 0..64 {
        for x in 0..64 {
            frame.extend(ycbcr10(PATCHES[patch(x, y)])[0].to_le_bytes());
        }
    }
    for c in 1..3 {
        for y in 0..32 {
            for x in 0..32 {
                frame.extend(ycbcr10(PATCHES[patch(x * 2, y * 2)])[c].to_le_bytes());
            }
        }
    }
    let raw = dir.join("hlg.yuv");
    std::fs::write(&raw, frame.repeat(3)).unwrap();
    let src = dir.join("HLG Source.mkv");
    #[rustfmt::skip]
    ffmpeg(&[
        "-f", "rawvideo", "-pix_fmt", "yuv420p10le", "-s", "64x64", "-r", "30",
        "-color_primaries", "bt2020", "-color_trc", "arib-std-b67", "-colorspace", "bt2020nc", "-color_range", "tv",
        "-i", raw.to_str().unwrap(), "-c:v", "ffv1", src.to_str().unwrap(),
    ]);

    let info = razor_media::probe(&src).unwrap();
    let v = info.video.as_ref().unwrap();
    assert_eq!((v.color_transfer.as_str(), v.bit_depth), ("arib-std-b67", 10));
    assert!(razor_media::needs_proxy(&info), "HEVC-like 10-bit HDR gets a proxy");
    let params = razor_media::proxy_conversion(&info);
    assert_eq!(params, razor_colorspace::conversion_for(&ColorSpace::BT2100_HLG, &ColorSpace::REC709));

    let lut = dir.join("Proxy, it's HLG.cube");
    std::fs::write(&lut, razor_media::proxy_lut(&info).expect("HLG needs a LUT")).unwrap();
    let out = dir.join("HLG Proxy.mp4");
    let args = razor_media::proxy_args(&info, src.to_str().unwrap(), out.to_str().unwrap(), lut.to_str().unwrap());
    let o = Command::new("ffmpeg").args(&args).stdin(std::process::Stdio::null()).output().unwrap();
    assert!(o.status.success(), "proxy: {}", String::from_utf8_lossy(&o.stderr));

    // Plain SDR: 8-bit, BT.709 tags, no HLG anywhere.
    let p = razor_media::probe(&out).unwrap();
    let pv = p.video.as_ref().unwrap();
    eprintln!("proxy: {} {}x{} {} bits, {} / {} / {}", pv.codec, pv.width, pv.height, pv.bit_depth, pv.color_primaries, pv.color_transfer, pv.color_matrix);
    assert_eq!((pv.codec.as_str(), pv.width, pv.height, pv.bit_depth), ("h264", 64, 64, 8));
    assert_eq!((pv.color_primaries.as_str(), pv.color_transfer.as_str(), pv.color_matrix.as_str()), ("bt709", "bt709", "bt709"));
    assert!(!pv.full_range);
    assert!(razor_colorspace::conversion_for(&ColorSpace::from_video_info(pv), &ColorSpace::REC709).is_identity(), "the proxy plays without a conversion");

    // Its pixels are the editor's picture of the source.
    let mut dec = VideoDecoder::open(&out, &DecoderOptions { hw: HwDecode::Off, threads: 1, ..Default::default() }).unwrap();
    let f = dec.next_frame().unwrap().expect("a frame");
    assert_eq!((f.layout, f.bit_depth), (PixelLayout::Yuv420p, 8));
    let (yp, up, vp) = (f.plane(0), f.plane(1), f.plane(2));
    let mut worst = 0i32;
    for (i, sig) in PATCHES.iter().enumerate() {
        let (x, y) = ((i % 2) * 32 + 16, (i / 2) * 32 + 16);
        let s = |p: &razor_media::Plane, x: usize, y: usize| p.data[y * p.stride + x] as f32 / 255.0;
        let rgb = YuvMatrix::Bt709.to_rgb(s(&yp, x, y), s(&up, x / 2, y / 2), s(&vp, x / 2, y / 2), false, 8);
        let got = rgb.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as i32);
        let want = to_display(*sig, &params).map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as i32);
        eprintln!("HLG {sig:?}: proxy {got:?}, to_display {want:?}");
        for c in 0..3 {
            worst = worst.max((got[c] - want[c]).abs());
        }
    }
    // 8-bit 4:2:0 H.264 of flat patches: a few code values at most.
    assert!(worst <= 4, "proxy is {worst}/255 off the editor's conversion");
}
