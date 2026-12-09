//! Color statistics for match color: CIE Lab mean and standard deviation per channel over a
//! few low-resolution frames spread across a clip. Decodes only the sampled frames (one seek
//! each), scaled down to 160 pixels wide, so even a 4K clip costs a handful of frame decodes.
//! Pass the proxy when there is one: it decodes far faster and gives the same numbers.

use crate::audio::init;
use crate::formats::{ColorStats, FORMAT_VERSION, FrameColor};
use anyhow::{Context as _, Result, anyhow};
use ffmpeg_next as ff;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub const SAMPLE_FRAMES: usize = 8;
const THUMB_W: u32 = 160;

/// sRGB 8-bit to linear, as a table.
fn srgb_lut() -> [f32; 256] {
    let mut t = [0.0f32; 256];
    for (i, v) in t.iter_mut().enumerate() {
        let c = i as f32 / 255.0;
        *v = if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    }
    t
}

/// Linear sRGB (D65) to CIE Lab.
pub fn linear_to_lab(r: f32, g: f32, b: f32) -> [f32; 3] {
    let x = (0.4124564 * r + 0.3575761 * g + 0.1804375 * b) / 0.95047;
    let y = 0.2126729 * r + 0.7151522 * g + 0.0721750 * b;
    let z = (0.0193339 * r + 0.1191920 * g + 0.9503041 * b) / 1.08883;
    let f = |t: f32| if t > 0.008856 { t.cbrt() } else { 7.787 * t + 16.0 / 116.0 };
    let (fx, fy, fz) = (f(x), f(y), f(z));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// Running Lab statistics.
#[derive(Default, Clone)]
pub struct LabAcc {
    n: f64,
    sum: [f64; 3],
    sq: [f64; 3],
}

impl LabAcc {
    pub fn add(&mut self, lab: [f32; 3]) {
        self.n += 1.0;
        for c in 0..3 {
            self.sum[c] += lab[c] as f64;
            self.sq[c] += (lab[c] as f64) * (lab[c] as f64);
        }
    }
    pub fn merge(&mut self, o: &LabAcc) {
        self.n += o.n;
        for c in 0..3 {
            self.sum[c] += o.sum[c];
            self.sq[c] += o.sq[c];
        }
    }
    pub fn mean_std(&self) -> ([f32; 3], [f32; 3]) {
        let mut m = [0.0f32; 3];
        let mut s = [0.0f32; 3];
        if self.n > 0.0 {
            for c in 0..3 {
                let mu = self.sum[c] / self.n;
                m[c] = mu as f32;
                s[c] = (self.sq[c] / self.n - mu * mu).max(0.0).sqrt() as f32;
            }
        }
        (m, s)
    }
}

/// Lab statistics of packed RGB24 pixels.
pub fn rgb24_stats(rgb: &[u8], width: usize, height: usize, stride: usize) -> LabAcc {
    let lut = srgb_lut();
    let mut acc = LabAcc::default();
    for y in 0..height {
        let row = &rgb[y * stride..y * stride + width * 3];
        for p in row.chunks_exact(3) {
            acc.add(linear_to_lab(lut[p[0] as usize], lut[p[1] as usize], lut[p[2] as usize]));
        }
    }
    acc
}

/// Sample `SAMPLE_FRAMES` frames of `path` and measure them.
pub fn color_stats(path: impl AsRef<Path>, cancel: Option<&AtomicBool>) -> Result<ColorStats> {
    init();
    let path = path.as_ref();
    let mut ictx = ff::format::input(path).with_context(|| format!("open {}", path.display()))?;
    let st = ictx.streams().best(ff::media::Type::Video).ok_or_else(|| anyhow!("{} has no video", path.display()))?;
    let si = st.index();
    let tb = f64::from(st.time_base());
    let mut ctx = ff::codec::context::Context::from_parameters(st.parameters())?;
    unsafe { (*ctx.as_mut_ptr()).thread_count = 2 };
    let mut dec = ctx.decoder().video()?;
    let dur_us = ictx.duration().max(0);
    let duration = dur_us as f64 / ff::ffi::AV_TIME_BASE as f64;
    let fmt_start = unsafe { (*ictx.as_ptr()).start_time };
    let start_s = if fmt_start == ff::ffi::AV_NOPTS_VALUE { 0.0 } else { fmt_start as f64 / ff::ffi::AV_TIME_BASE as f64 };
    let is_still = duration <= 0.0;
    let n = if is_still { 1 } else { SAMPLE_FRAMES };

    let mut total = LabAcc::default();
    let mut frames = Vec::new();
    let mut decoded = ff::frame::Video::empty();
    let mut rgb = ff::frame::Video::empty();
    let mut scaler: Option<(ff::software::scaling::Context, (i32, u32, u32))> = None;
    for k in 0..n {
        if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
            return Err(anyhow!("cancelled"));
        }
        let want = if is_still { 0.0 } else { duration * (k as f64 + 0.5) / n as f64 };
        if !is_still {
            let ts = ((want + start_s) * ff::ffi::AV_TIME_BASE as f64) as i64;
            if ictx.seek(ts, ..ts).is_err() {
                continue;
            }
            dec.flush();
        }
        let mut got = false;
        let mut sent_eof = false;
        let mut packets = 0;
        while !got {
            let mut pkt = ff::Packet::empty();
            let read = pkt.read(&mut ictx);
            match read {
                Ok(()) if pkt.stream() == si => {
                    packets += 1;
                    let _ = dec.send_packet(&pkt);
                }
                Ok(()) => continue,
                Err(ff::Error::Eof) if !sent_eof => {
                    let _ = dec.send_eof();
                    sent_eof = true;
                }
                Err(ff::Error::Eof) => break,
                Err(_) => {
                    packets += 1;
                    if packets > 5000 {
                        break;
                    }
                    continue;
                }
            }
            while dec.receive_frame(&mut decoded).is_ok() {
                let t = decoded.timestamp().map(|p| p as f64 * tb - start_s).unwrap_or(want);
                // Decode forward from the keyframe to the frame we asked for.
                if t + 0.02 < want && !sent_eof {
                    continue;
                }
                let key = (decoded.format() as i32, decoded.width(), decoded.height());
                if scaler.as_ref().map(|s| s.1 != key).unwrap_or(true) {
                    let w = decoded.width().min(THUMB_W).max(2);
                    let h = ((decoded.height() as f64 * w as f64 / decoded.width().max(1) as f64).round() as u32).max(2);
                    let mut s = ff::software::scaling::Context::get(decoded.format(), decoded.width(), decoded.height(), ff::format::Pixel::RGB24, w, h, ff::software::scaling::Flags::AREA)?;
                    set_colorspace(&mut s, &decoded);
                    scaler = Some((s, key));
                    rgb = ff::frame::Video::empty();
                }
                let s = &mut scaler.as_mut().unwrap().0;
                s.run(&decoded, &mut rgb)?;
                let acc = rgb24_stats(rgb.data(0), rgb.width() as usize, rgb.height() as usize, rgb.stride(0));
                let (m, sd) = acc.mean_std();
                frames.push(FrameColor { t: (t.max(0.0) * 1000.0).round() / 1000.0, mean: m, std: sd });
                total.merge(&acc);
                got = true;
                break;
            }
            if sent_eof && !got {
                break;
            }
        }
    }
    if frames.is_empty() {
        return Err(anyhow!("no frames decoded from {}", path.display()));
    }
    let (mean, std) = total.mean_std();
    Ok(ColorStats { version: FORMAT_VERSION, mean, std, frames })
}

/// Use the frame's own matrix (BT.709 for HD unless tagged otherwise) and range, so the stats
/// match what the viewer shows.
fn set_colorspace(s: &mut ff::software::scaling::Context, f: &ff::frame::Video) {
    use ff::util::color::{Range, Space};
    // SWS_CS_ITU709 = 1, SWS_CS_ITU601 = 5, SWS_CS_BT2020 = 9 (libswscale/swscale.h).
    let cs = match f.color_space() {
        Space::BT709 => 1,
        Space::BT2020NCL | Space::BT2020CL => 9,
        Space::BT470BG | Space::SMPTE170M => 5,
        _ if f.height() >= 720 => 1,
        _ => 5,
    };
    let full = matches!(f.color_range(), Range::JPEG) as i32;
    unsafe {
        let ptr = s.as_mut_ptr();
        let coefs = ff::ffi::sws_getCoefficients(cs);
        let dst = ff::ffi::sws_getCoefficients(5);
        ff::ffi::sws_setColorspaceDetails(ptr, coefs, full, dst, 1, 0, 1 << 16, 1 << 16);
    }
}

/// Reinhard color transfer parameters: per Lab channel, `out = (in - src.mean) * scale + ref.mean`.
/// Returns `(scale, offset)` per channel with `out = in * scale + offset`, scale clamped to
/// 0.5..2 so a near-flat clip doesn't blow up.
pub fn match_transfer(src: &ColorStats, reference: &ColorStats) -> [(f32, f32); 3] {
    let mut out = [(1.0, 0.0); 3];
    for c in 0..3 {
        let scale = if src.std[c] > 1e-3 { (reference.std[c] / src.std[c]).clamp(0.5, 2.0) } else { 1.0 };
        out[c] = (scale, reference.mean[c] - src.mean[c] * scale);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lab_reference_values() {
        let lut = srgb_lut();
        let white = linear_to_lab(1.0, 1.0, 1.0);
        assert!((white[0] - 100.0).abs() < 0.05 && white[1].abs() < 0.05 && white[2].abs() < 0.05, "{white:?}");
        let red = linear_to_lab(1.0, 0.0, 0.0);
        // sRGB red is Lab (53.24, 80.09, 67.20).
        assert!((red[0] - 53.24).abs() < 0.1 && (red[1] - 80.09).abs() < 0.2 && (red[2] - 67.20).abs() < 0.2, "{red:?}");
        let grey = linear_to_lab(lut[119], lut[119], lut[119]);
        assert!((grey[0] - 50.0).abs() < 0.3, "{grey:?}");
    }

    #[test]
    fn stats_of_two_colors() {
        // Half black, half white: L mean 50, std 50.
        let mut px = vec![0u8; 4 * 2 * 3];
        for p in px[12..].iter_mut() {
            *p = 255;
        }
        let acc = rgb24_stats(&px, 4, 2, 12);
        let (m, s) = acc.mean_std();
        assert!((m[0] - 50.0).abs() < 0.1 && (s[0] - 50.0).abs() < 0.1, "{m:?} {s:?}");
    }

    #[test]
    fn transfer_maps_means() {
        let a = ColorStats { mean: [40.0, 5.0, -5.0], std: [10.0, 2.0, 2.0], ..Default::default() };
        let b = ColorStats { mean: [60.0, 0.0, 0.0], std: [20.0, 4.0, 1.0], ..Default::default() };
        let t = match_transfer(&a, &b);
        for c in 0..3 {
            let out = a.mean[c] * t[c].0 + t[c].1;
            assert!((out - b.mean[c]).abs() < 1e-4);
        }
        assert_eq!(t[0].0, 2.0);
    }
}
