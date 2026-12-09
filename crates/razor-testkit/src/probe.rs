//! Reference probe: what ffprobe (the command-line tool, not Razor's own decoder) says about a
//! file, turned into manifest facts and a `razor_core::MediaInfo`. razor-media's probe tests can
//! compare against this. Needs `ffprobe` on PATH. JPEG and PNG headers (and JPEG EXIF
//! orientation) are read directly, so indexing thousands of photos stays quick.

use crate::library::{AudioFacts, VideoFacts};
use razor_core::{AudioInfo, MediaInfo, MediaKind, Rate, Sar, Time, VideoInfo};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

const STILL_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "avif", "heic", "heif", "bmp", "tif", "tiff", "gif"];

pub fn is_still_ext(ext: &str) -> bool {
    STILL_EXTS.contains(&ext.to_ascii_lowercase().as_str())
}

/// Everything the manifest records about one file.
#[derive(Clone, Debug)]
pub struct Probed {
    pub kind: MediaKind,
    pub container: String,
    pub size_bytes: u64,
    pub duration: f64,
    pub video: Option<VideoFacts>,
    pub audio: Vec<AudioFacts>,
    pub timecode: Option<String>,
    pub creation_time: Option<String>,
    /// `com.apple.quicktime.model` or similar, when the file says.
    pub device: Option<String>,
    pub media_info: MediaInfo,
}

fn ext_of(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// Run ffprobe and build the facts. `count_frames` counts video packets (reads the whole file).
pub fn probe(path: &Path, count_frames: bool) -> Result<Probed, String> {
    let mut cmd = Command::new("ffprobe");
    cmd.args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"]);
    if count_frames {
        cmd.arg("-count_packets");
    }
    cmd.arg(path);
    let out = cmd.output().map_err(|e| format!("can't run ffprobe: {e}"))?;
    if !out.status.success() {
        return Err(format!("ffprobe failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let j: Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("ffprobe json: {e}"))?;
    Ok(from_ffprobe(path, &j))
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}
fn num(v: &Value, k: &str) -> f64 {
    match v.get(k) {
        Some(Value::String(x)) => x.parse().unwrap_or(0.0),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    }
}
fn ratio(r: &str) -> Option<(u32, u32)> {
    let (a, b) = r.split_once(['/', ':'])?;
    let (a, b) = (a.trim().parse::<u32>().ok()?, b.trim().parse::<u32>().ok()?);
    (a > 0 && b > 0).then_some((a, b))
}
fn tag(v: &Value, k: &str) -> Option<String> {
    let t = v.get("tags")?;
    t.get(k).or_else(|| t.get(&k.to_ascii_uppercase())).and_then(|x| x.as_str()).map(|x| x.to_string())
}

/// A stream's name: its `title` tag, else a QuickTime track name (`handler_name`) that isn't
/// just the muxer's default.
fn track_name(v: &Value) -> String {
    if let Some(t) = tag(v, "title") {
        return t;
    }
    match tag(v, "handler_name") {
        Some(h) if !["SoundHandler", "VideoHandler", "Core Media Audio", "Core Media Video", "Apple Sound Media Handler", "Apple Video Media Handler", "DataHandler", "TimeCodeHandler", "ISO Media file produced by Google Inc."].contains(&h.trim()) => h,
        _ => String::new(),
    }
}

pub fn bit_depth(pix_fmt: &str) -> u8 {
    for (pat, d) in [("p16", 16), ("p14", 14), ("p12", 12), ("p10", 10), ("p9", 9), ("48", 16), ("64", 16), ("12le", 12), ("10le", 10)] {
        if pix_fmt.contains(pat) {
            return d;
        }
    }
    8
}

pub fn pix_fmt_has_alpha(pix_fmt: &str) -> bool {
    ["yuva", "rgba", "bgra", "argb", "abgr", "gbrap", "ya8", "ya16", "rgba64", "bgra64"].iter().any(|p| pix_fmt.starts_with(p))
}

/// Build facts from ffprobe's JSON (`-show_format -show_streams`, optionally `-count_packets`).
pub fn from_ffprobe(path: &Path, j: &Value) -> Probed {
    let ext = ext_of(path);
    let fmt = &j["format"];
    let streams: Vec<&Value> = j["streams"].as_array().map(|a| a.iter().collect()).unwrap_or_default();
    let size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or_else(|_| num(fmt, "size") as u64);
    let still = is_still_ext(&ext);
    let duration = if still { 0.0 } else { num(fmt, "duration") };

    let vs = streams.iter().find(|s| {
        s["codec_type"] == "video" && s.get("disposition").and_then(|d| d.get("attached_pic")).and_then(|x| x.as_i64()).unwrap_or(0) == 0
    });
    let video = vs.map(|v| video_facts(path, v, duration, still));
    let audio: Vec<AudioFacts> = streams
        .iter()
        .filter(|s| s["codec_type"] == "audio")
        .map(|a| AudioFacts {
            index: a["index"].as_u64().unwrap_or(0) as u32,
            codec: s(a, "codec_name"),
            sample_rate: num(a, "sample_rate") as u32,
            channels: a["channels"].as_u64().unwrap_or(0) as u16,
            layout: s(a, "channel_layout"),
            sample_fmt: s(a, "sample_fmt"),
            title: track_name(a),
        })
        .collect();
    let timecode = tag(fmt, "timecode").or_else(|| streams.iter().find_map(|s| tag(s, "timecode")));
    let creation_time = tag(fmt, "creation_time");
    let device = tag(fmt, "com.apple.quicktime.model").or_else(|| tag(fmt, "model"));
    let kind = if still {
        MediaKind::Image
    } else if video.is_some() {
        MediaKind::Video
    } else {
        MediaKind::Audio
    };
    let media_info = MediaInfo {
        kind,
        duration: if still { Time::MAX } else { Time::from_secs(duration) },
        video: video.as_ref().map(|v| VideoInfo {
            width: v.width,
            height: v.height,
            rate: if still { Rate::FPS_30 } else { core_rate(v) },
            rotation: v.rotation,
            codec: v.codec.clone(),
            pix_fmt: v.pix_fmt.clone(),
            bit_depth: v.bit_depth,
            has_alpha: v.has_alpha,
            color_primaries: v.color_primaries.clone(),
            color_transfer: v.color_transfer.clone(),
            color_matrix: v.color_matrix.clone(),
            full_range: v.full_range,
            stream_index: v.index,
            sar: Sar::parse(&v.sar).unwrap_or_default(),
            vfr: v.vfr,
            avg_fps: v.avg_fps,
            // ffprobe's r_frame_rate is the rate every timestamp fits: the fastest the frames come.
            max_fps: v.fps_value,
        }),
        audio: audio
            .iter()
            .map(|a| AudioInfo { stream_index: a.index, sample_rate: a.sample_rate, channels: a.channels, codec: a.codec.clone() })
            .collect(),
        container: ext.clone(),
        creation_time: creation_time.clone(),
        timecode: timecode.clone(),
        file_size: size_bytes,
    };
    Probed { kind, container: ext, size_bytes, duration, video, audio, timecode, creation_time, device, media_info }
}

fn core_rate(v: &VideoFacts) -> Rate {
    if !v.vfr {
        if let Some((n, d)) = ratio(&v.fps) {
            // Keep exact standard fractions; snap odd ones (phones write 59.94 as 60000/1001,
            // some muxers write 2997/100).
            let r = Rate::new(n, d);
            let snapped = Rate::from_f64(r.fps());
            return if snapped.den != 1000 { snapped } else { r };
        }
    }
    Rate::from_f64(if v.avg_fps > 0.0 { v.avg_fps } else { v.fps_value })
}

fn video_facts(path: &Path, v: &Value, duration: f64, still: bool) -> VideoFacts {
    let width = v["width"].as_u64().unwrap_or(0) as u32;
    let height = v["height"].as_u64().unwrap_or(0) as u32;
    let pix_fmt = s(v, "pix_fmt");
    // Display matrix rotation is counter-clockwise in ffprobe; razor_core wants clockwise.
    let mut rotation = v
        .get("side_data_list")
        .and_then(|l| l.as_array())
        .and_then(|l| l.iter().find_map(|sd| sd.get("rotation").and_then(|r| r.as_f64())))
        .map(|r| (-(r.round() as i32)).rem_euclid(360))
        .unwrap_or(0);
    if still {
        if let Some(o) = jpeg_exif_orientation(path) {
            rotation = match o {
                3 | 4 => 180,
                5 | 6 => 90,
                7 | 8 => 270,
                _ => 0,
            };
        }
    }
    let sar = s(v, "sample_aspect_ratio");
    let (sn, sd) = ratio(&sar).unwrap_or((1, 1));
    let (mut dw, mut dh) = ((width as u64 * sn as u64 / sd as u64) as u32, height);
    if rotation % 180 == 90 {
        std::mem::swap(&mut dw, &mut dh);
    }
    let fps = s(v, "r_frame_rate");
    let fps_value = ratio(&fps).map(|(a, b)| a as f64 / b as f64).unwrap_or(0.0);
    let avg = ratio(&s(v, "avg_frame_rate")).map(|(a, b)| a as f64 / b as f64).unwrap_or(0.0);
    let frames = if still {
        1
    } else {
        v.get("nb_read_packets")
            .or_else(|| v.get("nb_frames"))
            .and_then(|x| x.as_str().and_then(|s| s.parse().ok()).or_else(|| x.as_u64()))
            .unwrap_or(0)
    };
    // Some containers (MKV, WebM) don't store an average rate; work it out from the frame count.
    let avg_fps = if avg > 0.0 { avg } else if frames > 1 && duration > 0.0 { frames as f64 / duration } else { fps_value };
    let vfr = !still && fps_value > 0.0 && avg_fps > 0.0 && ((fps_value - avg_fps).abs() / fps_value) > 0.005;
    let alpha_tag = tag(v, "alpha_mode").map(|a| a == "1").unwrap_or(false);
    let range = s(v, "color_range");
    VideoFacts {
        index: v["index"].as_u64().unwrap_or(0) as u32,
        codec: s(v, "codec_name"),
        profile: s(v, "profile"),
        bit_depth: {
            let raw = num(v, "bits_per_raw_sample") as u8;
            if raw > 0 { raw } else { bit_depth(&pix_fmt) }
        },
        has_alpha: pix_fmt_has_alpha(&pix_fmt) || alpha_tag,
        pix_fmt,
        width,
        height,
        display_width: dw,
        display_height: dh,
        sar: if sar.is_empty() || sar == "0:1" { "1:1".into() } else { sar },
        fps,
        fps_value,
        avg_fps: (avg_fps * 1000.0).round() / 1000.0,
        vfr,
        frames,
        rotation,
        color_primaries: clean(s(v, "color_primaries")),
        color_transfer: clean(s(v, "color_transfer")),
        color_matrix: clean(s(v, "color_space")),
        full_range: range == "pc",
    }
}

fn clean(s: String) -> String {
    if s == "unknown" { String::new() } else { s }
}

/// EXIF orientation (1 to 8) of a JPEG, read from its APP1 segment.
pub fn jpeg_exif_orientation(path: &Path) -> Option<u16> {
    let ext = ext_of(path);
    if ext != "jpg" && ext != "jpeg" {
        return None;
    }
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; 256 * 1024];
    let n = std::io::Read::read(&mut f, &mut buf).ok()?;
    let b = &buf[..n];
    if b.len() < 4 || b[0] != 0xFF || b[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 4 <= b.len() && b[i] == 0xFF {
        let marker = b[i + 1];
        let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
        if marker == 0xE1 && b.get(i + 4..i + 10) == Some(b"Exif\0\0") {
            let t = b.get(i + 10..i + 2 + len)?;
            let le = t.get(0..2)? == b"II";
            let u16_at = |o: usize| -> Option<u16> {
                let x = [*t.get(o)?, *t.get(o + 1)?];
                Some(if le { u16::from_le_bytes(x) } else { u16::from_be_bytes(x) })
            };
            let u32_at = |o: usize| -> Option<u32> {
                let x = [*t.get(o)?, *t.get(o + 1)?, *t.get(o + 2)?, *t.get(o + 3)?];
                Some(if le { u32::from_le_bytes(x) } else { u32::from_be_bytes(x) })
            };
            let ifd = u32_at(4)? as usize;
            let count = u16_at(ifd)? as usize;
            for e in 0..count {
                let o = ifd + 2 + e * 12;
                if u16_at(o)? == 0x0112 {
                    return u16_at(o + 8);
                }
            }
            return None;
        }
        if marker == 0xDA {
            break;
        }
        i += 2 + len;
    }
    None
}

/// Size and alpha of a PNG or JPEG from its header, without decoding or running ffprobe.
pub fn image_header(path: &Path) -> Option<(String, u32, u32, bool)> {
    let ext = ext_of(path);
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; 512 * 1024];
    let n = std::io::Read::read(&mut f, &mut buf).ok()?;
    let b = &buf[..n];
    if b.starts_with(b"\x89PNG\r\n\x1a\n") && b.len() >= 26 {
        let w = u32::from_be_bytes([b[16], b[17], b[18], b[19]]);
        let h = u32::from_be_bytes([b[20], b[21], b[22], b[23]]);
        let color = b[25];
        return Some(("png".into(), w, h, color == 4 || color == 6));
    }
    if b.starts_with(&[0xFF, 0xD8]) {
        let mut i = 2;
        while i + 9 < b.len() {
            if b[i] != 0xFF {
                i += 1;
                continue;
            }
            let m = b[i + 1];
            if m == 0xD8 || m == 0x01 || (0xD0..=0xD7).contains(&m) || m == 0xFF {
                i += if m == 0xFF { 1 } else { 2 };
                continue;
            }
            let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
            if matches!(m, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
                let h = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
                let w = u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32;
                return Some(("mjpeg".into(), w, h, false));
            }
            i += 2 + len;
        }
        let _ = ext;
    }
    None
}
