//! Proxy spec: what a proxy is and the exact FFmpeg arguments the helper runs to make one.
//!
//! A proxy is H.264 at `long_side` pixels on its longer edge (540 by default), a keyframe
//! every 12 frames, no B-frames, `-tune fastdecode`, AAC stereo, rotation baked in (FFmpeg
//! autorotates while decoding and writes no display matrix, so the proxy is upright with
//! rotation 0), timestamps passed through untouched so proxy frame N sits at the same media
//! time as original frame N. HDR (HLG / PQ) sources are tone mapped to SDR BT.709 so the proxy
//! doesn't look washed out.
//!
//! razor-media writes its own proxy spec in parallel; the two must agree (see the report).

use razor_core::MediaInfo;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProxySpec {
    /// Pixels on the longer side.
    pub long_side: u32,
    pub gop: u32,
    pub crf: u32,
    pub preset: String,
    pub audio_bitrate_k: u32,
}

impl Default for ProxySpec {
    fn default() -> Self {
        ProxySpec { long_side: 540, gop: 12, crf: 23, preset: "veryfast".into(), audio_bitrate_k: 128 }
    }
}

/// Codecs the R7 can't hardware-decode or that decode slowly in software.
const HEAVY_CODECS: &[&str] = &["hevc", "h265", "prores", "dnxhd", "av1", "vp9", "mpeg2video", "mjpeg", "cfhd", "ffv1"];

impl ProxySpec {
    /// Does this media need a proxy to play smoothly? HEVC, ProRes, DNxHR, AV1, VP9, anything
    /// over 1080p (by its upright long side over 1920), anything over 8 bits, and anything over
    /// 60 fps.
    pub fn needed(info: &MediaInfo) -> bool {
        let Some(v) = &info.video else { return false };
        if info.kind != razor_core::MediaKind::Video {
            return false;
        }
        let codec = v.codec.to_ascii_lowercase();
        HEAVY_CODECS.iter().any(|c| codec == *c) || v.width.max(v.height) > 1920 || v.bit_depth > 8 || v.rate.fps() > 61.0
    }

    /// Output size for a source of this upright display size (even numbers, aspect kept).
    pub fn size(&self, display_w: u32, display_h: u32) -> (u32, u32) {
        let (w, h) = (display_w.max(1) as f64, display_h.max(1) as f64);
        let k = (self.long_side as f64 / w.max(h)).min(1.0);
        let even = |x: f64| (((x * k) / 2.0).round() as u32 * 2).max(2);
        (even(w), even(h))
    }

    /// Video filter chain (after FFmpeg's autorotate).
    pub fn video_filter(&self, transfer: &str) -> String {
        let l = self.long_side;
        let scale = format!("scale=w={l}:h={l}:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=bicubic");
        let t = transfer.to_ascii_lowercase();
        let hdr = t.contains("arib-std-b67") || t.contains("hlg") || t.contains("smpte2084") || t.contains("pq");
        if hdr {
            // Scale first (cheap), then tone map HDR to SDR Rec.709.
            format!("{scale},zscale=t=linear:npl=203,format=gbrpf32le,zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,format=yuv420p")
        } else {
            format!("{scale},format=yuv420p")
        }
    }

    /// FFmpeg arguments after `-i <input>`, ending with the output path. Progress goes to
    /// stdout (`-progress pipe:1`).
    pub fn ffmpeg_args(&self, transfer: &str, output: &str) -> Vec<String> {
        let g = self.gop.to_string();
        [
            "-map", "0:v:0", "-map", "0:a:0?", "-vf", &self.video_filter(transfer),
            "-c:v", "libx264", "-preset", &self.preset, "-crf", &self.crf.to_string(),
            "-g", &g, "-keyint_min", &g, "-sc_threshold", "0", "-bf", "0", "-tune", "fastdecode",
            "-fps_mode", "passthrough",
            "-c:a", "aac", "-b:a", &format!("{}k", self.audio_bitrate_k), "-ac", "2",
            "-map_metadata", "-1", "-movflags", "+faststart",
            "-progress", "pipe:1", "-nostats", output,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_keep_aspect_and_long_side() {
        let s = ProxySpec::default();
        assert_eq!(s.size(1920, 1080), (540, 304));
        assert_eq!(s.size(1080, 1920), (304, 540));
        assert_eq!(s.size(320, 240), (320, 240));
        assert!(s.video_filter("arib-std-b67").contains("tonemap"));
        assert!(!s.video_filter("bt709").contains("tonemap"));
        let a = s.ffmpeg_args("bt709", "out.mp4");
        assert!(a.windows(2).any(|w| w[0] == "-g" && w[1] == "12"));
        assert!(a.windows(2).any(|w| w[0] == "-bf" && w[1] == "0"));
        assert_eq!(a.last().unwrap(), "out.mp4");
    }
}
