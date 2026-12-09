//! `probe`: what's in a media file, as a `razor_core::MediaInfo`.

use crate::input::{Input, stream_rotation};
use crate::util::{cstr, ts_to_time};
use anyhow::{Result, anyhow};
use ffmpeg_next::ffi;
use razor_core::{AudioInfo, MediaInfo, MediaKind, Rate, Sar, Time, VideoInfo};
use std::path::Path;

/// Extensions treated as still images (they last as long as the clip on the timeline).
pub const STILL_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "heic", "heif", "webp", "bmp", "tif", "tiff", "avif", "jxl", "tga", "dpx", "exr"];

pub fn is_still_path(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).map(|e| STILL_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str())).unwrap_or(false)
}

/// Read a file's streams and metadata. Fast: it reads headers, not frames (FFmpeg may read a
/// few packets for files without headers).
pub fn probe(path: &Path) -> Result<MediaInfo> {
    let input = Input::open(path)?;
    let file_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let names = input.format_names();
    let container = container_name(&names, &ext);
    let still_container = names.split(',').any(|n| n.ends_with("_pipe") || n == "image2");

    let video = input.best_video().map(|i| video_info(&input, i));
    let audio: Vec<AudioInfo> = input
        .audio_streams()
        .into_iter()
        .map(|i| {
            let p = input.par(i);
            AudioInfo {
                stream_index: i as u32,
                sample_rate: p.sample_rate.max(0) as u32,
                channels: p.ch_layout.nb_channels.max(0) as u16,
                codec: codec_name(p.codec_id),
            }
        })
        .collect();

    let is_still = video.is_some() && audio.is_empty() && (still_container || is_still_path(path)) && single_frame(&input);
    let kind = if is_still {
        MediaKind::Image
    } else if video.is_some() {
        MediaKind::Video
    } else if !audio.is_empty() {
        MediaKind::Audio
    } else {
        return Err(anyhow!("no video or audio streams in {}", path.display()));
    };

    let mut video = video;
    if kind == MediaKind::Image {
        if let (Some(v), Some((w, h))) = (video.as_mut(), tile_grid_size(&input)) {
            v.width = w;
            v.height = h;
        }
    }

    let duration = if kind == MediaKind::Image {
        Time::MAX
    } else {
        input
            .duration()
            .or_else(|| {
                let i = input.best_video().or_else(|| input.best_audio())?;
                let d = unsafe { (*input.stream(i)).duration };
                (d != ffi::AV_NOPTS_VALUE && d > 0).then(|| ts_to_time(d, input.time_base(i)))
            })
            .unwrap_or(Time::ZERO)
    };

    let creation_time = input
        .tag("com.apple.quicktime.creationdate")
        .or_else(|| input.tag("creation_time"))
        .or_else(|| (0..input.nb_streams()).find_map(|i| input.stream_tag(i, "creation_time")));
    let timecode = input.tag("timecode").or_else(|| (0..input.nb_streams()).find_map(|i| input.stream_tag(i, "timecode")));

    Ok(MediaInfo { kind, duration, video, audio, container, creation_time, timecode, file_size })
}

fn container_name(names: &str, ext: &str) -> String {
    let list: Vec<&str> = names.split(',').collect();
    if !ext.is_empty() && list.contains(&ext) {
        return ext.to_string();
    }
    let first = list.first().copied().unwrap_or("");
    match first.strip_suffix("_pipe") {
        Some(s) => s.to_string(),
        None if first == "image2" && !ext.is_empty() => ext.to_string(),
        None => first.to_string(),
    }
}

/// Containers like image2 and the *_pipe demuxers hold one picture; an animated GIF or WebP
/// has more and plays as video.
fn single_frame(input: &Input) -> bool {
    let Some(i) = input.best_video() else { return false };
    let n = unsafe { (*input.stream(i)).nb_frames };
    n <= 1
}

pub(crate) fn codec_name(id: ffi::AVCodecID) -> String {
    cstr(unsafe { ffi::avcodec_get_name(id) })
}

/// Frame rate of a stream. Phones record variable rate: the average snaps to the standard
/// rate it obviously is (29.98 -> 29.97). When the average doesn't look standard but the base
/// rate does (a clip mixing 30 and 15 fps), the base rate wins.
pub(crate) fn stream_rate(input: &Input, i: usize) -> Rate {
    let st = unsafe { &*input.stream(i) };
    let q = |r: ffi::AVRational| if r.num > 0 && r.den > 0 { Some(r.num as f64 / r.den as f64) } else { None };
    let avg = q(st.avg_frame_rate).filter(|f| *f > 0.5 && *f < 1000.0);
    let base = q(st.r_frame_rate).filter(|f| *f > 0.5 && *f < 1000.0);
    let standard = |f: f64| {
        let r = Rate::from_f64(f);
        (r.den != 1000 || r.num % 1000 == 0).then_some(r)
    };
    if let Some(r) = avg.and_then(standard) {
        return r;
    }
    if let Some(r) = base.and_then(standard) {
        return r;
    }
    avg.or(base).map(Rate::from_f64).unwrap_or(Rate::FPS_30)
}

fn video_info(input: &Input, i: usize) -> VideoInfo {
    let p = input.par(i);
    let fmt = p.format;
    let desc = if fmt >= 0 { unsafe { ffi::av_pix_fmt_desc_get(crate::frame::pix_fmt(fmt)) } } else { std::ptr::null() };
    let (pix_fmt, bit_depth, has_alpha) = if desc.is_null() {
        (String::new(), p.bits_per_raw_sample.clamp(0, 16) as u8, false)
    } else {
        let d = unsafe { &*desc };
        (cstr(d.name), d.comp[0].depth as u8, d.flags as i32 & ffi::AV_PIX_FMT_FLAG_ALPHA != 0)
    };
    let bit_depth = if bit_depth == 0 { 8 } else { bit_depth };
    let name = |s: *const std::os::raw::c_char| {
        let v = cstr(s);
        if v == "unknown" || v == "reserved" { String::new() } else { v }
    };
    let (prim, trc, spc) = unsafe {
        (
            if p.color_primaries == ffi::AVColorPrimaries::AVCOL_PRI_UNSPECIFIED { String::new() } else { name(ffi::av_color_primaries_name(p.color_primaries)) },
            if p.color_trc == ffi::AVColorTransferCharacteristic::AVCOL_TRC_UNSPECIFIED { String::new() } else { name(ffi::av_color_transfer_name(p.color_trc)) },
            if p.color_space == ffi::AVColorSpace::AVCOL_SPC_UNSPECIFIED { String::new() } else { name(ffi::av_color_space_name(p.color_space)) },
        )
    };
    let full_range = p.color_range == ffi::AVColorRange::AVCOL_RANGE_JPEG || pix_fmt.starts_with("yuvj");
    let rate = stream_rate(input, i);
    let timing = frame_timing(input, i);
    VideoInfo {
        width: p.width.max(0) as u32,
        height: p.height.max(0) as u32,
        rate,
        rotation: stream_rotation(p),
        codec: codec_name(p.codec_id),
        pix_fmt,
        bit_depth,
        has_alpha,
        color_primaries: prim,
        color_transfer: trc,
        color_matrix: spc,
        full_range,
        stream_index: i as u32,
        sar: stream_sar(input, i),
        vfr: timing.is_vfr(rate),
        avg_fps: timing.avg_fps,
        max_fps: timing.max_fps,
    }
}

/// Pixel shape: the stream's, else the codec's (FFmpeg writes 0:1 for "not set").
fn stream_sar(input: &Input, i: usize) -> Sar {
    let st = unsafe { &*input.stream(i) };
    let p = input.par(i);
    let r = if st.sample_aspect_ratio.num > 0 && st.sample_aspect_ratio.den > 0 { st.sample_aspect_ratio } else { p.sample_aspect_ratio };
    if r.num > 0 && r.den > 0 { Sar::new(r.num as u32, r.den as u32) } else { Sar::SQUARE }
}

/// Frame timing measured from the container's sample index (MP4 and MOV list every frame), or
/// from FFmpeg's average and base rates when there is no index. Reads no packets.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct FrameTiming {
    /// Frames over their span. 0 when unknown.
    pub avg_fps: f64,
    /// One over the shortest gap between frames. 0 when unknown.
    pub max_fps: f64,
    /// The gaps between frames differ by more than timestamp rounding.
    pub uneven: bool,
}

impl FrameTiming {
    /// From frame timestamps in seconds, in decode order. Gaps are sorted into presentation
    /// order first so B-frame reordering doesn't count as variable rate.
    pub(crate) fn from_times(times: &[f64]) -> FrameTiming {
        let mut t: Vec<f64> = times.iter().copied().filter(|x| x.is_finite()).collect();
        t.sort_by(f64::total_cmp);
        t.dedup();
        if t.len() < 3 {
            return FrameTiming::default();
        }
        let span = t[t.len() - 1] - t[0];
        if span <= 0.0 {
            return FrameTiming::default();
        }
        let gaps: Vec<f64> = t.windows(2).map(|w| w[1] - w[0]).collect();
        let avg_gap = span / gaps.len() as f64;
        let min_gap = gaps.iter().copied().fold(f64::MAX, f64::min);
        let max_gap = gaps.iter().copied().fold(0.0, f64::max);
        // A 1/90000 or 1/600 timebase rounds each gap a little; 1 ms plus 2% covers that.
        let tol = 0.001 + avg_gap * 0.02;
        FrameTiming { avg_fps: 1.0 / avg_gap, max_fps: if min_gap > 0.0 { 1.0 / min_gap } else { 0.0 }, uneven: max_gap - min_gap > tol }
    }

    /// Variable rate: the gaps are uneven, or the measured average is off the nominal rate.
    pub(crate) fn is_vfr(&self, nominal: Rate) -> bool {
        if self.uneven {
            return true;
        }
        let n = nominal.fps();
        self.avg_fps > 0.0 && n > 0.0 && (self.avg_fps - n).abs() / n > 0.01
    }
}

/// Most index entries to look at. A 10 minute 60 fps clip has 36000; past this the timing of
/// the head of the file stands in for the whole.
const MAX_INDEX_ENTRIES: i32 = 100_000;

fn frame_timing(input: &Input, i: usize) -> FrameTiming {
    let st = input.stream(i);
    let tb = input.time_base(i);
    if tb.num <= 0 || tb.den <= 0 {
        return FrameTiming::default();
    }
    let n = unsafe { ffi::avformat_index_get_entries_count(st) }.min(MAX_INDEX_ENTRIES);
    let mut times = Vec::with_capacity(n.max(0) as usize);
    let mut all_key = true;
    for k in 0..n {
        let e = unsafe { ffi::avformat_index_get_entry(st, k) };
        if e.is_null() {
            break;
        }
        let e = unsafe { &*e };
        if e.timestamp == ffi::AV_NOPTS_VALUE {
            continue;
        }
        all_key &= e.flags() & ffi::AVINDEX_KEYFRAME as i32 != 0;
        times.push(e.timestamp as f64 * tb.num as f64 / tb.den as f64);
    }
    // An index of keyframes only (Matroska cues) says nothing about frame gaps, unless every
    // frame is a keyframe (intra codecs: ProRes, DNxHR, MJPEG).
    let desc = unsafe { ffi::avcodec_descriptor_get(input.par(i).codec_id) };
    let intra = !desc.is_null() && unsafe { (*desc).props } & ffi::AV_CODEC_PROP_INTRA_ONLY as i32 != 0;
    if times.len() >= 3 && (!all_key || intra) {
        return FrameTiming::from_times(&times);
    }
    // No usable index: FFmpeg's average rate against its base rate.
    let s = unsafe { &*st };
    let q = |r: ffi::AVRational| if r.num > 0 && r.den > 0 { r.num as f64 / r.den as f64 } else { 0.0 };
    let (avg, base) = (q(s.avg_frame_rate), q(s.r_frame_rate));
    let uneven = avg > 0.0 && base > 0.0 && (avg - base).abs() / base > 0.01;
    FrameTiming { avg_fps: avg, max_fps: if uneven { base.max(avg) } else { 0.0 }, uneven }
}

/// Canvas size of a HEIF/AVIF tile grid (iPhone photos are 512x512 tiles). FFmpeg 7.1 and
/// later only (stream groups); older FFmpeg reports the first tile's size.
#[cfg(not(ffmpeg_7_1))]
pub(crate) fn tile_grid_size(_input: &Input) -> Option<(u32, u32)> {
    None
}

/// Canvas size of a HEIF/AVIF tile grid (iPhone photos are 512x512 tiles).
#[cfg(ffmpeg_7_1)]
pub(crate) fn tile_grid_size(input: &Input) -> Option<(u32, u32)> {
    unsafe {
        let ctx = &*input.ctx;
        for g in 0..ctx.nb_stream_groups as usize {
            let grp = &**ctx.stream_groups.add(g);
            if grp.type_ == ffi::AVStreamGroupParamsType::AV_STREAM_GROUP_PARAMS_TILE_GRID {
                let tg = &*grp.params.tile_grid;
                if tg.width > 0 && tg.height > 0 {
                    return Some((tg.width as u32, tg.height as u32));
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containers() {
        assert_eq!(container_name("mov,mp4,m4a,3gp,3g2,mj2", "mov"), "mov");
        assert_eq!(container_name("mov,mp4,m4a,3gp,3g2,mj2", "mp4"), "mp4");
        assert_eq!(container_name("png_pipe", "png"), "png");
        assert_eq!(container_name("matroska,webm", "mkv"), "matroska");
        assert_eq!(container_name("wav", "wav"), "wav");
    }

    #[test]
    fn timing_constant_and_variable() {
        let cfr: Vec<f64> = (0..300).map(|k| k as f64 * 1001.0 / 30000.0).collect();
        let t = FrameTiming::from_times(&cfr);
        assert!(!t.uneven);
        assert!((t.avg_fps - 29.97).abs() < 0.01, "{t:?}");
        assert!(!t.is_vfr(Rate::FPS_29_97));
        // B-frame order (decode order differs from display order) is still constant rate.
        let mut reordered = cfr.clone();
        reordered.swap(10, 11);
        assert!(!FrameTiming::from_times(&reordered).uneven);
        // A phone clip that drops to 15 fps for a second, timestamps on a 1/600 timebase.
        let mut vfr = Vec::new();
        let mut x = 0.0;
        for k in 0..120 {
            vfr.push((x * 600.0f64).round() / 600.0);
            x += if (30..45).contains(&k) { 1.0 / 15.0 } else { 1.0 / 30.0 };
        }
        let t = FrameTiming::from_times(&vfr);
        assert!(t.uneven);
        assert!(t.is_vfr(Rate::FPS_30));
        assert!(t.avg_fps < 30.0 && t.avg_fps > 25.0, "{t:?}");
        assert!((t.max_fps - 30.0).abs() < 1.0, "{t:?}");
        // Constant but off the nominal rate counts as variable.
        let slow: Vec<f64> = (0..100).map(|k| k as f64 / 25.0).collect();
        assert!(FrameTiming::from_times(&slow).is_vfr(Rate::FPS_30));
        assert_eq!(FrameTiming::from_times(&[0.0, 1.0]), FrameTiming::default());
    }
}
