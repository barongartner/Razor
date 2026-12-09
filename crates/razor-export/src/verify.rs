//! Checking an export. FFmpeg-style tools exit 0 on broken output, so an export is only trusted
//! once the file has been opened, its streams counted, and frames at several times decoded and
//! compared with what the renderer draws at those times (PSNR).

use crate::decode::VideoReader;
use crate::export::FrameSlot;
use crate::ff::{self, InputCtx, Packet};
use crate::preset::Container;
use crate::render::{FrameRenderer, PixelLayout};
use crate::timing::{Layout, Timing};
use anyhow::{Context, Result};
use ffmpeg_next::ffi::*;
use razor_core::Rate;
use serde::{Deserialize, Serialize};
use std::ffi::CStr;
use std::os::raw::c_int;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VerifyOptions {
    /// How many frames to decode and compare (spread over the range, first and last included).
    #[serde(default = "five")]
    pub frames: u32,
    /// Lowest acceptable PSNR in dB against the renderer's frame. GIF uses at most 18 (palette
    /// dithering).
    #[serde(default = "thirty")]
    pub min_psnr: f64,
}

fn five() -> u32 {
    5
}
fn thirty() -> f64 {
    30.0
}

impl Default for VerifyOptions {
    fn default() -> Self {
        VerifyOptions { frames: 5, min_psnr: 30.0 }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StreamProbe {
    /// `video` or `audio` (or another FFmpeg media type name).
    pub kind: String,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub pix_fmt: String,
    pub fps: f64,
    /// Packets in the stream (one per frame for video).
    pub packets: u64,
    pub sample_rate: u32,
    pub channels: u16,
    /// From the first packet's start to the last packet's end.
    pub duration_secs: f64,
    pub color_space: String,
    pub color_range: String,
    /// Display rotation from the stream's display matrix, degrees (0 when there is none).
    #[serde(default)]
    pub rotation: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProbeInfo {
    pub container: String,
    pub duration_secs: f64,
    pub size_bytes: u64,
    pub streams: Vec<StreamProbe>,
}

impl ProbeInfo {
    pub fn video(&self) -> Option<&StreamProbe> {
        self.streams.iter().find(|s| s.kind == "video")
    }
    pub fn audio(&self) -> Option<&StreamProbe> {
        self.streams.iter().find(|s| s.kind == "audio")
    }
}

fn cs(p: *const std::os::raw::c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() } }
}

/// Open the file and read every packet: streams, codecs, sizes, packet counts, durations.
/// Reads but doesn't decode, so it's fast even for long files.
pub fn probe(path: &Path) -> Result<ProbeInfo> {
    let mut input = InputCtx::open(path)?;
    let n = input.nb_streams();
    let mut streams: Vec<StreamProbe> = Vec::with_capacity(n);
    let mut first = vec![i64::MAX; n];
    let mut last = vec![i64::MIN; n];
    for i in 0..n {
        let st = input.stream(i);
        let par = input.params(i);
        let fr = if st.avg_frame_rate.num > 0 { st.avg_frame_rate } else { st.r_frame_rate };
        unsafe {
            streams.push(StreamProbe {
                kind: cs(av_get_media_type_string(par.codec_type)),
                codec: ff::codec_name(par.codec_id),
                width: par.width.max(0) as u32,
                height: par.height.max(0) as u32,
                pix_fmt: if par.codec_type == AVMediaType::AVMEDIA_TYPE_VIDEO { ff::pix_fmt_name(par.format) } else { String::new() },
                fps: if fr.num > 0 && fr.den > 0 { fr.num as f64 / fr.den as f64 } else { 0.0 },
                packets: 0,
                sample_rate: par.sample_rate.max(0) as u32,
                channels: par.ch_layout.nb_channels.max(0) as u16,
                duration_secs: 0.0,
                color_space: cs(av_color_space_name(par.color_space)),
                color_range: cs(av_color_range_name(par.color_range)),
                rotation: {
                    let sd = av_packet_side_data_get(par.coded_side_data, par.nb_coded_side_data, AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX);
                    if sd.is_null() || (*sd).size < 36 { 0.0 } else { av_display_rotation_get((*sd).data as *const i32) }
                },
            });
        }
    }
    let mut pkt = Packet::new();
    while input.read(&mut pkt)? {
        let p = unsafe { &*pkt.0 };
        let i = p.stream_index as usize;
        if i >= n {
            continue;
        }
        streams[i].packets += 1;
        let ts = if p.pts != AV_NOPTS_VALUE { p.pts } else { p.dts };
        if ts != AV_NOPTS_VALUE {
            first[i] = first[i].min(ts);
            last[i] = last[i].max(ts + p.duration.max(0));
        }
    }
    for i in 0..n {
        if first[i] != i64::MAX {
            let tb = input.stream(i).time_base;
            streams[i].duration_secs = (last[i] - first[i]) as f64 * tb.num as f64 / tb.den.max(1) as f64;
        }
    }
    let container = unsafe { cs((*(*input.0).iformat).name) };
    Ok(ProbeInfo {
        container,
        duration_secs: input.duration_us().map(|d| d as f64 / 1e6).unwrap_or(0.0),
        size_bytes: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        streams,
    })
}

/// What the file should contain.
#[derive(Clone, Debug)]
pub struct Expected {
    pub container: Container,
    pub geom: Option<Layout>,
    pub rate: Rate,
    pub timing: Timing,
    pub has_audio: bool,
    pub channels: u16,
    pub sample_rate: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameCheck {
    /// Output frame index and the time it should be at.
    pub frame: u64,
    pub time_secs: f64,
    /// Time of the frame actually decoded there.
    pub decoded_secs: f64,
    pub psnr: f64,
    pub ok: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VerifyReport {
    pub ok: bool,
    pub probe: ProbeInfo,
    pub checks: Vec<FrameCheck>,
    pub problems: Vec<String>,
    /// Things worth knowing that don't make the file wrong (a muxer shifting the start).
    #[serde(default)]
    pub notes: Vec<String>,
}

/// PSNR in dB over the RGB channels of two RGBA8 images (capped at 100 for identical images).
pub fn psnr_rgba(a: &[u8], a_stride: usize, b: &[u8], b_stride: usize, w: u32, h: u32) -> f64 {
    let mut sum = 0u64;
    for y in 0..h as usize {
        let ra = &a[y * a_stride..y * a_stride + w as usize * 4];
        let rb = &b[y * b_stride..y * b_stride + w as usize * 4];
        for (pa, pb) in ra.chunks_exact(4).zip(rb.chunks_exact(4)) {
            for c in 0..3 {
                let d = pa[c] as i32 - pb[c] as i32;
                sum += (d * d) as u64;
            }
        }
    }
    let n = w as u64 * h as u64 * 3;
    if sum == 0 || n == 0 {
        return 100.0;
    }
    let mse = sum as f64 / n as f64;
    (10.0 * (255.0f64 * 255.0 / mse).log10()).min(100.0)
}

/// Which output frames to check: `n` spread evenly, first and last included.
pub fn sample_frames(total: u64, n: u32) -> Vec<u64> {
    if total == 0 || n == 0 {
        return Vec::new();
    }
    if n == 1 || total == 1 {
        return vec![0];
    }
    let n = (n as u64).min(total);
    let mut v: Vec<u64> = (0..n).map(|i| (i * (total - 1) + (n - 1) / 2) / (n - 1)).collect();
    v.dedup();
    v
}

fn threshold(c: Container, opts: &VerifyOptions) -> f64 {
    if c == Container::Gif { opts.min_psnr.min(18.0) } else { opts.min_psnr }
}

/// Copy the encoder-visible region of a slot to a tight RGBA8 buffer.
fn slot_rgba(slot: &FrameSlot, out: &mut [u8]) {
    let (w, h) = (slot.geom.out_w, slot.geom.out_h);
    for y in 0..h {
        for x in 0..w {
            let px = slot.out_pixel(x, y);
            let i = (y as usize * w as usize + x as usize) * 4;
            out[i..i + 4].copy_from_slice(&px);
        }
    }
}

/// Put `rgba` (tight rows) through the output's pixel format and back, the way the encoder and
/// the decoder convert, so a reference compared with a decoded 4:2:0 frame has lost the same
/// chroma detail. Without this, saturated edges (graphics, HDR clips mapped to the edge of
/// BT.709) cap the PSNR near 30 dB even for a perfect encode, and PSNR would measure 4:2:0
/// instead of the codec and the pipeline. Formats without subsampled chroma are left alone.
pub fn through_pix_fmt(rgba: &mut [u8], w: u32, h: u32, pix_fmt: &str, color_space: &str, color_range: &str) -> Result<()> {
    let Ok(name) = std::ffi::CString::new(pix_fmt) else { return Ok(()) };
    let fmt = unsafe { av_get_pix_fmt(name.as_ptr()) };
    if fmt == AVPixelFormat::AV_PIX_FMT_NONE {
        return Ok(());
    }
    let desc = unsafe { av_pix_fmt_desc_get(fmt) };
    if desc.is_null() {
        return Ok(());
    }
    let d = unsafe { &*desc };
    // AV_PIX_FMT_FLAG_RGB (pixdesc.h).
    let rgb = d.flags & (1 << 5) != 0;
    if rgb || d.nb_components < 3 || (d.log2_chroma_w == 0 && d.log2_chroma_h == 0) {
        return Ok(());
    }
    let cs = match color_space {
        "bt709" => SWS_CS_ITU709 as c_int,
        "bt2020nc" | "bt2020c" => SWS_CS_BT2020 as c_int,
        "smpte170m" | "bt470bg" => SWS_CS_ITU601 as c_int,
        _ if h >= 720 || w >= 1280 => SWS_CS_ITU709 as c_int,
        _ => SWS_CS_ITU601 as c_int,
    };
    let full = matches!(color_range, "pc" | "jpeg");
    let yuv = ff::Frame::video(fmt, w, h)?;
    let stride = [w as c_int * 4, 0, 0, 0];
    let mut to = ff::Sws::new(w, h, AVPixelFormat::AV_PIX_FMT_RGBA, w, h, fmt, crate::encode::sws_flags())?;
    to.colorspace(SWS_CS_DEFAULT as c_int, true, cs, full);
    let mut back = ff::Sws::new(w, h, fmt, w, h, AVPixelFormat::AV_PIX_FMT_RGBA, crate::encode::sws_flags())?;
    back.colorspace(cs, full, SWS_CS_DEFAULT as c_int, true);
    unsafe {
        let f = &*yuv.0;
        let src = [rgba.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null()];
        sws_scale(to.0, src.as_ptr(), stride.as_ptr(), 0, h as c_int, f.data.as_ptr(), f.linesize.as_ptr());
        let dst = [rgba.as_mut_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()];
        sws_scale(back.0, f.data.as_ptr() as *const *const u8, f.linesize.as_ptr(), 0, h as c_int, dst.as_ptr(), stride.as_ptr());
    }
    Ok(())
}

/// Check a written video/audio file against what it should contain and, given the renderer,
/// against the frames it draws.
pub fn verify(path: &Path, exp: &Expected, renderer: Option<&mut (dyn FrameRenderer + '_)>, opts: &VerifyOptions) -> Result<VerifyReport> {
    verify_frames(path, exp, renderer, opts, &[])
}

/// `verify`, also comparing the output frames in `extra` (smart rendering checks every splice).
pub fn verify_frames(path: &Path, exp: &Expected, renderer: Option<&mut (dyn FrameRenderer + '_)>, opts: &VerifyOptions, extra: &[u64]) -> Result<VerifyReport> {
    let probe = probe(path).with_context(|| format!("probing {}", path.display()))?;
    let mut problems = Vec::new();
    let mut notes = Vec::new();
    let mut checks = Vec::new();
    let fd = 1.0 / exp.rate.fps();
    if let Some(g) = exp.geom {
        match probe.video() {
            None => problems.push("no video stream".into()),
            Some(v) => {
                if (v.width, v.height) != (g.out_w, g.out_h) {
                    problems.push(format!("video is {}x{}, expected {}x{}", v.width, v.height, g.out_w, g.out_h));
                }
                if v.packets != exp.timing.frames {
                    problems.push(format!("{} video frames, expected {}", v.packets, exp.timing.frames));
                }
                let want = exp.timing.duration().secs();
                if exp.container != Container::Gif && (v.duration_secs - want).abs() > fd * 1.01 {
                    problems.push(format!("video lasts {:.3}s, expected {want:.3}s", v.duration_secs));
                }
            }
        }
    }
    if exp.has_audio {
        match probe.audio() {
            None => problems.push("no audio stream".into()),
            Some(a) => {
                if a.sample_rate != exp.sample_rate {
                    problems.push(format!("audio at {} Hz, expected {}", a.sample_rate, exp.sample_rate));
                }
                if exp.channels > 0 && a.channels != exp.channels {
                    problems.push(format!("{} audio channels, expected {}", a.channels, exp.channels));
                }
                let want = exp.timing.samples as f64 / exp.sample_rate.max(1) as f64;
                // Codec framing (AAC 1024, MP3 1152) and priming: allow two codec frames.
                if (a.duration_secs - want).abs() > 0.05 {
                    problems.push(format!("audio lasts {:.3}s, expected {want:.3}s", a.duration_secs));
                }
            }
        }
    }
    if let (Some(g), Some(r)) = (exp.geom, renderer) {
        if probe.video().is_some() {
            let min = threshold(exp.container, opts);
            let mut slot = FrameSlot::new(g, PixelLayout::Rgba8);
            let (w, h) = (g.out_w, g.out_h);
            let mut want = vec![0u8; w as usize * h as usize * 4];
            let mut got = vec![0u8; w as usize * h as usize * 4];
            let mut reader = VideoReader::open(path)?;
            // Frame times count from the first frame: some muxers (Matroska in FFmpeg 7.1)
            // shift every stream by the audio encoder's priming delay. That moves video and
            // audio together, so it's a note, not a fault.
            let v0 = reader.seek(0.0)?;
            if v0.abs() > 0.001 {
                notes.push(format!("the picture starts {:.1} ms into the file (container start offset)", v0 * 1000.0));
            }
            let mut frames = sample_frames(exp.timing.frames, opts.frames);
            frames.extend(extra.iter().copied().filter(|&k| k < exp.timing.frames));
            frames.sort_unstable();
            frames.dedup();
            for k in frames {
                let t = k as f64 * fd;
                r.render(exp.timing.frame_time(k), &mut slot.target())?;
                slot_rgba(&slot, &mut want);
                if let Some(v) = probe.video() {
                    through_pix_fmt(&mut want, w, h, &v.pix_fmt, &v.color_space, &v.color_range)?;
                }
                let dt = reader.seek(t + v0)? - v0;
                reader.to_rgba(w, h, &mut got, w as usize * 4)?;
                let psnr = psnr_rgba(&want, w as usize * 4, &got, w as usize * 4, w, h);
                let time_ok = exp.container == Container::Gif || (dt - t).abs() < fd * 0.5;
                let ok = psnr >= min && time_ok;
                if !time_ok {
                    problems.push(format!("frame {k} should be at {t:.3}s, decoded {dt:.3}s"));
                }
                if psnr < min {
                    problems.push(format!("frame {k} at {t:.3}s: PSNR {psnr:.1} dB, below {min:.1}"));
                }
                checks.push(FrameCheck { frame: k, time_secs: t, decoded_secs: dt, psnr, ok });
            }
        }
    }
    Ok(VerifyReport { ok: problems.is_empty(), probe, checks, problems, notes })
}

/// Check PNG outputs: each sampled file decodes at the right size and matches the renderer.
pub fn verify_images(files: &[String], timing: &Timing, g: Layout, renderer: &mut (dyn FrameRenderer + '_), opts: &VerifyOptions) -> Result<VerifyReport> {
    let mut problems = Vec::new();
    let mut checks = Vec::new();
    let mut slot = FrameSlot::new(g, PixelLayout::Rgba8);
    let (w, h) = (g.out_w, g.out_h);
    let mut want = vec![0u8; w as usize * h as usize * 4];
    let mut got = vec![0u8; w as usize * h as usize * 4];
    let mut first_probe = ProbeInfo::default();
    for k in sample_frames(files.len() as u64, opts.frames) {
        let path = Path::new(&files[k as usize]);
        let p = probe(path)?;
        if let Some(v) = p.video() {
            if (v.width, v.height) != (w, h) {
                problems.push(format!("{} is {}x{}, expected {w}x{h}", path.display(), v.width, v.height));
                continue;
            }
        } else {
            problems.push(format!("{} has no picture", path.display()));
            continue;
        }
        if k == 0 {
            first_probe = p;
        }
        renderer.render(timing.frame_time(k), &mut slot.target())?;
        slot_rgba(&slot, &mut want);
        let mut reader = VideoReader::open(path)?;
        reader.next()?;
        reader.to_rgba(w, h, &mut got, w as usize * 4)?;
        let psnr = psnr_rgba(&want, w as usize * 4, &got, w as usize * 4, w, h);
        let ok = psnr >= opts.min_psnr;
        if !ok {
            problems.push(format!("{}: PSNR {psnr:.1} dB, below {:.1}", path.display(), opts.min_psnr));
        }
        let t = timing.frame_time(k).secs() - timing.range.start.secs();
        checks.push(FrameCheck { frame: k, time_secs: t, decoded_secs: t, psnr, ok });
    }
    Ok(VerifyReport { ok: problems.is_empty(), probe: first_probe, checks, problems, notes: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_frames_spread() {
        assert_eq!(sample_frames(100, 5), vec![0, 25, 50, 74, 99]);
        assert_eq!(sample_frames(3, 5), vec![0, 1, 2]);
        assert_eq!(sample_frames(1, 5), vec![0]);
        assert!(sample_frames(0, 5).is_empty());
    }

    #[test]
    fn psnr_basics() {
        let a = vec![100u8; 16 * 16 * 4];
        assert_eq!(psnr_rgba(&a, 64, &a, 64, 16, 16), 100.0);
        let mut b = a.clone();
        for px in b.chunks_exact_mut(4) {
            px[0] = 110;
        }
        // MSE = 100 / 3 on average over RGB.
        let p = psnr_rgba(&a, 64, &b, 64, 16, 16);
        assert!((p - 10.0 * (65025.0f64 / (100.0 / 3.0)).log10()).abs() < 1e-9, "{p}");
    }

    #[test]
    fn reference_goes_through_420_like_the_encoder() {
        // Red and blue one-pixel stripes: 4:2:0 can't hold them, so the round trip changes the
        // picture a lot; flat color comes back within a few steps (8-bit limited range); 4:4:4 and RGB are left alone.
        let (w, h) = (16u32, 16u32);
        let stripes: Vec<u8> = (0..w * h).flat_map(|i| if i % 2 == 0 { [255, 0, 0, 255] } else { [0, 0, 255, 255] }).collect();
        let mut a = stripes.clone();
        through_pix_fmt(&mut a, w, h, "yuv420p", "bt709", "tv").unwrap();
        assert!(psnr_rgba(&a, 64, &stripes, 64, w, h) < 20.0);
        let flat: Vec<u8> = (0..w * h).flat_map(|_| [40u8, 120, 200, 255]).collect();
        let mut b = flat.clone();
        through_pix_fmt(&mut b, w, h, "yuv420p", "bt709", "tv").unwrap();
        assert!(b.iter().zip(&flat).all(|(x, y)| x.abs_diff(*y) <= 4), "{:?}", &b[..4]);
        for f in ["yuv444p", "rgb24", "gray", "not_a_format"] {
            let mut c = stripes.clone();
            through_pix_fmt(&mut c, w, h, f, "bt709", "tv").unwrap();
            assert_eq!(c, stripes, "{f}");
        }
    }
}
