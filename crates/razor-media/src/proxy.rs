//! Proxy spec: which files get a proxy, the ffmpeg command that makes one, and where it goes.
//! razor-analysis runs the command on the render helper.
//!
//! A proxy is H.264 at 540p (the SHORT side is 540, so 960x540 landscape or 540x960 vertical;
//! never upscaled), a keyframe every 12 frames, no B-frames, `-tune fastdecode`, 8-bit 4:2:0,
//! AAC audio. Rotation is baked in: the picture is stored upright and the proxy carries no
//! rotation, so its frames come out of `VideoDecoder` with `rotation == 0`. Timestamps pass
//! through untouched (`-fps_mode passthrough`, demuxer time base), so proxy frame times match
//! the original's, frame for frame, even for variable-rate phone footage.
//!
//! Color: a proxy is always plain SDR the renderer shows as is (`ClipColors` gives proxies the
//! identity conversion). Rec.709 sources keep their tags. HDR (HLG, PQ) and wide-gamut sources
//! are brought into Rec.709 with the editor's own conversion, baked into a 3D LUT
//! (`proxy_lut`, razor-colorspace's `lut::cube`) that ffmpeg applies with `lut3d`
//! (tetrahedral), then tagged BT.709 limited range. An 8-bit proxy never carries HLG or PQ
//! tags: it would be tone mapped a second time, or shown washed out. The proxy bakes in the
//! default conversion; a clip's own HDR override applies to the original only.
//! razor-analysis' `ProxySpec` builds its helper jobs the same way.

use crate::util::media_key;
use razor_colorspace::{ColorSpace, ConversionParams, lut};
use razor_core::{MediaInfo, MediaKind};
use std::path::{Path, PathBuf};

pub const PROXY_DIR: &str = r"F:\Space\Razor\Proxies";
pub const PROXY_SHORT_SIDE: u32 = 540;
pub const PROXY_GOP: u32 = 12;
/// Files above this bitrate get a proxy even when their codec decodes fast.
pub const PROXY_BITRATE_LIMIT: u64 = 40_000_000;
/// Files with more pixels than 1920x1200 get a proxy.
pub const PROXY_PIXEL_LIMIT: u64 = 1920 * 1200;

/// Why a file needs a proxy (empty: it plays fine from the original).
pub fn proxy_reasons(info: &MediaInfo) -> Vec<&'static str> {
    let mut why = Vec::new();
    if info.kind != MediaKind::Video {
        return why;
    }
    let Some(v) = &info.video else { return why };
    match v.codec.as_str() {
        "hevc" | "h265" => why.push("HEVC has no hardware decoder on the R7"),
        "prores" | "dnxhd" | "cfhd" => why.push("intra-frame camera codec"),
        _ => {}
    }
    if v.width as u64 * v.height as u64 > PROXY_PIXEL_LIMIT {
        why.push("larger than 1080p");
    }
    if v.bit_depth > 8 {
        why.push("more than 8 bits per sample");
    }
    if bitrate(info) > PROXY_BITRATE_LIMIT {
        why.push("very high bitrate");
    }
    if v.rate.fps() > 61.0 {
        why.push("above 60 fps");
    }
    why
}

pub fn needs_proxy(info: &MediaInfo) -> bool {
    !proxy_reasons(info).is_empty()
}

/// Average bits per second over the whole file (0 when unknown).
pub fn bitrate(info: &MediaInfo) -> u64 {
    let secs = info.duration.secs();
    if !(secs > 0.0) || info.duration == razor_core::Time::MAX {
        return 0;
    }
    (info.file_size as f64 * 8.0 / secs) as u64
}

/// Upright proxy size: short side `PROXY_SHORT_SIDE` (or the original's if smaller), long side
/// to keep the aspect ratio, both even.
pub fn proxy_size(info: &MediaInfo) -> Option<(u32, u32)> {
    let (w, h) = info.display_size()?;
    if w == 0 || h == 0 {
        return None;
    }
    let short = w.min(h);
    let target = PROXY_SHORT_SIDE.min(short);
    let s = target as f64 / short as f64;
    let even = |x: f64| (((x / 2.0).round() as u32) * 2).max(2);
    Some((even(w as f64 * s), even(h as f64 * s)))
}

/// The conversion a proxy of this media bakes in: the editor's default for its tags into
/// Rec.709 (identity for Rec.709 sources).
pub fn proxy_conversion(info: &MediaInfo) -> ConversionParams {
    match &info.video {
        Some(v) => razor_colorspace::conversion_for(&ColorSpace::from_video_info(v), &ColorSpace::REC709),
        None => ConversionParams::identity(),
    }
}

/// The .cube file `proxy_args` needs at its `lut_file` (None: the source is Rec.709 already).
pub fn proxy_lut(info: &MediaInfo) -> Option<String> {
    let p = proxy_conversion(info);
    (!p.is_identity()).then(|| lut::cube(&p, lut::DEFAULT_SIZE, "Razor proxy"))
}

/// ffmpeg arguments (without the program name) that make the proxy of `input` at `output`.
/// When `proxy_lut` gives a LUT, write it to `lut_file` first (ffmpeg reads it from there;
/// relative paths are from ffmpeg's working folder).
pub fn proxy_args(info: &MediaInfo, input: &str, output: &str, lut_file: &str) -> Vec<String> {
    let (w, h) = proxy_size(info).unwrap_or((960, 540));
    let convert = !proxy_conversion(info).is_identity();
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-y", "-i", input].iter().map(|s| s.to_string()).collect();
    let push = |a: &mut Vec<String>, xs: &[&str]| a.extend(xs.iter().map(|s| s.to_string()));
    push(&mut a, &["-map", "0:v:0", "-map", "0:a?", "-map_metadata", "0"]);
    // Autorotate (ffmpeg's default) turns the frames upright before this filter and drops the
    // display matrix from the output, so w x h is the upright size.
    let vf = match &info.video {
        Some(v) if convert => lut::ffmpeg_filter(&ColorSpace::from_video_info(v), Some((w, h)), lut_file),
        _ => format!("scale={w}:{h}:flags=bicubic,format=yuv420p"),
    };
    push(&mut a, &["-vf", &vf]);
    push(&mut a, &["-fps_mode", "passthrough", "-enc_time_base:v", "demux"]);
    push(&mut a, &[
        "-c:v", "libx264", "-preset", "veryfast", "-tune", "fastdecode", "-crf", "22",
        "-g", &PROXY_GOP.to_string(), "-keyint_min", "1", "-bf", "0", "-pix_fmt", "yuv420p",
    ]);
    if convert {
        push(&mut a, &lut::FFMPEG_TAGS);
    } else if let Some(v) = &info.video {
        if !v.color_primaries.is_empty() {
            push(&mut a, &["-color_primaries", &v.color_primaries]);
        }
        if !v.color_transfer.is_empty() {
            push(&mut a, &["-color_trc", &v.color_transfer]);
        }
        if !v.color_matrix.is_empty() {
            push(&mut a, &["-colorspace", &v.color_matrix]);
        }
        push(&mut a, &["-color_range", "tv"]);
    } else {
        push(&mut a, &["-color_range", "tv"]);
    }
    push(&mut a, &["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart", output]);
    a
}

/// `proxy_args` as one bash command line (`ffmpeg ...`), quoted for the helper's shell.
pub fn proxy_command(info: &MediaInfo, input: &str, output: &str, lut_file: &str) -> String {
    let mut s = String::from("ffmpeg");
    for arg in proxy_args(info, input, output, lut_file) {
        s.push(' ');
        s.push_str(&shell_quote(&arg));
    }
    s
}

/// Quote one argument for bash.
pub fn shell_quote(arg: &str) -> String {
    let safe = !arg.is_empty() && arg.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=+,@%".contains(c));
    if safe { arg.to_string() } else { format!("'{}'", arg.replace('\'', r"'\''")) }
}

/// Where the proxy of `original` lives: `<dir>\<file stem> Proxy <key>.mp4`. The key comes
/// from the original's path, size and modified time, so a replaced file gets a fresh proxy.
pub fn proxy_path(proxy_dir: &Path, original: &Path) -> PathBuf {
    let stem = original.file_stem().and_then(|s| s.to_str()).unwrap_or("Media");
    let key = media_key(original);
    proxy_dir.join(format!("{stem} Proxy {}.mp4", &key[..8]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::{AudioInfo, Rate, Time, VideoInfo};

    fn info(codec: &str, w: u32, h: u32, rot: i32, depth: u8, secs: f64, size: u64) -> MediaInfo {
        MediaInfo {
            kind: MediaKind::Video,
            duration: Time::from_secs(secs),
            video: Some(VideoInfo {
                width: w,
                height: h,
                rate: Rate::FPS_30,
                rotation: rot,
                codec: codec.into(),
                pix_fmt: "yuv420p".into(),
                bit_depth: depth,
                color_primaries: "bt709".into(),
                color_transfer: "bt709".into(),
                color_matrix: "bt709".into(),
                ..Default::default()
            }),
            audio: vec![AudioInfo { stream_index: 1, sample_rate: 48000, channels: 2, codec: "aac".into() }],
            container: "mov".into(),
            creation_time: None,
            timecode: None,
            file_size: size,
        }
    }

    #[test]
    fn decisions() {
        assert!(!needs_proxy(&info("h264", 1920, 1080, 0, 8, 10.0, 15_000_000)));
        assert!(!needs_proxy(&info("h264", 1920, 1200, 0, 8, 10.0, 15_000_000)));
        assert!(needs_proxy(&info("hevc", 1920, 1080, 90, 8, 10.0, 15_000_000)));
        assert!(needs_proxy(&info("h264", 3840, 2160, 0, 8, 10.0, 15_000_000)));
        assert!(needs_proxy(&info("h264", 1920, 1080, 0, 10, 10.0, 15_000_000)));
        assert!(needs_proxy(&info("h264", 1920, 1080, 0, 8, 10.0, 100_000_000)));
        let mut still = info("png", 4000, 3000, 0, 8, 1.0, 1);
        still.kind = MediaKind::Image;
        assert!(!needs_proxy(&still));
    }

    #[test]
    fn sizes_follow_rotation() {
        assert_eq!(proxy_size(&info("hevc", 1920, 1080, 0, 8, 1.0, 1)), Some((960, 540)));
        assert_eq!(proxy_size(&info("hevc", 1920, 1080, 90, 8, 1.0, 1)), Some((540, 960)));
        assert_eq!(proxy_size(&info("hevc", 3840, 2160, 270, 8, 1.0, 1)), Some((540, 960)));
        assert_eq!(proxy_size(&info("hevc", 640, 360, 0, 8, 1.0, 1)), Some((640, 360)));
        assert_eq!(proxy_size(&info("hevc", 1440, 1080, 0, 8, 1.0, 1)), Some((720, 540)));
    }

    #[test]
    fn args_and_quoting() {
        let a = proxy_args(&info("hevc", 1920, 1080, 90, 8, 1.0, 1), "in file.mov", "out.mp4", "p.cube");
        let s = a.join(" ");
        assert!(s.contains("scale=540:960"));
        assert!(s.contains("-g 12"));
        assert!(s.contains("-bf 0"));
        assert!(s.contains("-tune fastdecode"));
        assert_eq!(a.last().unwrap(), "out.mp4");
        let c = proxy_command(&info("hevc", 1920, 1080, 0, 8, 1.0, 1), "Warm Up's.mov", "o.mp4", "p.cube");
        assert!(c.starts_with("ffmpeg -hide_banner"));
        assert!(c.contains(r"'Warm Up'\''s.mov'"));
    }

    fn tagged(primaries: &str, transfer: &str, matrix: &str, depth: u8) -> MediaInfo {
        let mut i = info("hevc", 1920, 1080, 90, depth, 1.0, 1);
        let v = i.video.as_mut().unwrap();
        v.color_primaries = primaries.into();
        v.color_transfer = transfer.into();
        v.color_matrix = matrix.into();
        v.pix_fmt = if depth > 8 { "yuv420p10le".into() } else { "yuv420p".into() };
        i
    }

    /// The value after `flag` in `args`.
    fn arg<'a>(a: &'a [String], flag: &str) -> Option<&'a str> {
        a.windows(2).find(|w| w[0] == flag).map(|w| w[1].as_str())
    }

    #[test]
    fn rec709_sources_keep_their_tags_and_get_no_lut() {
        let i = tagged("bt709", "bt709", "bt709", 8);
        assert!(proxy_conversion(&i).is_identity());
        assert!(proxy_lut(&i).is_none());
        let a = proxy_args(&i, "in.mov", "out.mp4", "p.cube");
        assert_eq!(arg(&a, "-vf"), Some("scale=540:960:flags=bicubic,format=yuv420p"));
        assert_eq!((arg(&a, "-color_primaries"), arg(&a, "-color_trc"), arg(&a, "-colorspace"), arg(&a, "-color_range")), (Some("bt709"), Some("bt709"), Some("bt709"), Some("tv")));
    }

    #[test]
    fn hdr_sources_are_tone_mapped_through_the_lut_and_tagged_bt709() {
        for (trc, name) in [("arib-std-b67", "HLG"), ("smpte2084", "PQ")] {
            let i = tagged("bt2020", trc, "bt2020nc", 10);
            let want = razor_colorspace::conversion_for(&ColorSpace::from_video_info(i.video.as_ref().unwrap()), &ColorSpace::REC709);
            assert_eq!(proxy_conversion(&i), want, "{name}");
            let cube = proxy_lut(&i).expect("HDR needs a LUT");
            assert!(cube.contains(&format!("LUT_3D_SIZE {}", lut::DEFAULT_SIZE)));
            let a = proxy_args(&i, "in.mov", "out.mp4", "work/p.cube");
            let vf = arg(&a, "-vf").unwrap();
            assert!(vf.starts_with("scale=540:960:flags=bicubic:in_color_matrix=bt2020:in_range=tv,format=gbrp16le,lut3d=file=work/p.cube:interp=tetrahedral,"), "{vf}");
            assert!(vf.ends_with("format=yuv420p,setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709"), "{vf}");
            assert_eq!((arg(&a, "-color_primaries"), arg(&a, "-color_trc"), arg(&a, "-colorspace"), arg(&a, "-color_range")), (Some("bt709"), Some("bt709"), Some("bt709"), Some("tv")), "{name}");
            let all = a.join(" ");
            assert!(!all.contains("arib") && !all.contains("2084") && !all.contains("bt2020nc") && !all.contains("zscale") && !all.contains("tonemap"), "{name}: {all}");
            assert_eq!(arg(&a, "-pix_fmt"), Some("yuv420p"));
        }
    }

    #[test]
    fn wide_gamut_sdr_is_converted_too() {
        // Display P3 SDR (iPhone photos and some screen recordings): Rec.709 after the proxy.
        let i = tagged("smpte432", "bt709", "bt709", 8);
        assert!(!proxy_conversion(&i).is_identity());
        let a = proxy_args(&i, "in.mov", "out.mp4", "p.cube");
        assert!(arg(&a, "-vf").unwrap().contains("lut3d="));
        assert_eq!(arg(&a, "-color_primaries"), Some("bt709"));
    }

    #[test]
    fn paths() {
        let p = proxy_path(Path::new("proxies"), &Path::new("clips").join("Warm Up Nov 6.mov"));
        let name = p.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("Warm Up Nov 6 Proxy "));
        assert!(name.ends_with(".mp4"));
    }
}
