//! Proxy spec: which files get a proxy, the ffmpeg command that makes one, and where it goes.
//! razor-analysis runs the command on the render helper.
//!
//! A proxy is H.264 at 540p (the SHORT side is 540, so 960x540 landscape or 540x960 vertical;
//! never upscaled), a keyframe every 12 frames, no B-frames, `-tune fastdecode`, 8-bit 4:2:0,
//! AAC audio. Rotation is baked in: the picture is stored upright and the proxy carries no
//! rotation, so its frames come out of `VideoDecoder` with `rotation == 0`. Timestamps pass
//! through untouched (`-fps_mode passthrough`, demuxer time base), so proxy frame times match
//! the original's, frame for frame, even for variable-rate phone footage. Color tags are copied
//! so the renderer treats proxy and original alike.

use crate::util::media_key;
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

/// ffmpeg arguments (without the program name) that make the proxy of `input` at `output`.
pub fn proxy_args(info: &MediaInfo, input: &str, output: &str) -> Vec<String> {
    let (w, h) = proxy_size(info).unwrap_or((960, 540));
    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-y", "-i", input].iter().map(|s| s.to_string()).collect();
    let push = |a: &mut Vec<String>, xs: &[&str]| a.extend(xs.iter().map(|s| s.to_string()));
    push(&mut a, &["-map", "0:v:0", "-map", "0:a?", "-map_metadata", "0"]);
    // Autorotate (ffmpeg's default) turns the frames upright before this filter and drops the
    // display matrix from the output, so w x h is the upright size.
    push(&mut a, &["-vf", &format!("scale={w}:{h}:flags=bicubic,format=yuv420p")]);
    push(&mut a, &["-fps_mode", "passthrough", "-enc_time_base:v", "demux"]);
    push(&mut a, &[
        "-c:v", "libx264", "-preset", "veryfast", "-tune", "fastdecode", "-crf", "22",
        "-g", &PROXY_GOP.to_string(), "-keyint_min", "1", "-bf", "0", "-pix_fmt", "yuv420p",
    ]);
    if let Some(v) = &info.video {
        if !v.color_primaries.is_empty() {
            push(&mut a, &["-color_primaries", &v.color_primaries]);
        }
        if !v.color_transfer.is_empty() {
            push(&mut a, &["-color_trc", &v.color_transfer]);
        }
        if !v.color_matrix.is_empty() {
            push(&mut a, &["-colorspace", &v.color_matrix]);
        }
    }
    push(&mut a, &["-color_range", "tv"]);
    push(&mut a, &["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart", output]);
    a
}

/// `proxy_args` as one bash command line (`ffmpeg ...`), quoted for the helper's shell.
pub fn proxy_command(info: &MediaInfo, input: &str, output: &str) -> String {
    let mut s = String::from("ffmpeg");
    for arg in proxy_args(info, input, output) {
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
        let a = proxy_args(&info("hevc", 1920, 1080, 90, 8, 1.0, 1), "in file.mov", "out.mp4");
        let s = a.join(" ");
        assert!(s.contains("scale=540:960"));
        assert!(s.contains("-g 12"));
        assert!(s.contains("-bf 0"));
        assert!(s.contains("-tune fastdecode"));
        assert_eq!(a.last().unwrap(), "out.mp4");
        let c = proxy_command(&info("hevc", 1920, 1080, 0, 8, 1.0, 1), "Warm Up's.mov", "o.mp4");
        assert!(c.starts_with("ffmpeg -hide_banner"));
        assert!(c.contains(r"'Warm Up'\''s.mov'"));
    }

    #[test]
    fn paths() {
        let p = proxy_path(Path::new(r"F:\Space\Razor\Proxies"), Path::new(r"C:\clips\Warm Up Nov 6.mov"));
        let name = p.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("Warm Up Nov 6 Proxy "));
        assert!(name.ends_with(".mp4"));
    }
}
