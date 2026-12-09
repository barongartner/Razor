//! Proxy spec: what a proxy is and the exact FFmpeg arguments the helper runs to make one.
//!
//! A proxy is H.264 with `short_side` pixels on its shorter edge (540 by default: 960x540
//! landscape, 540x960 vertical, never upscaled), a keyframe every 12 frames, no B-frames,
//! `-tune fastdecode`, AAC stereo, rotation baked in (FFmpeg autorotates while decoding and
//! writes no display matrix, so the proxy is upright with rotation 0), timestamps passed
//! through untouched so proxy frame N sits at the same media time as original frame N.
//!
//! Color: the proxy is plain SDR that plays without a conversion (the renderer's `ClipColors`
//! gives proxies the identity). Rec.709 sources keep their tags. HDR (HLG, PQ) and wide-gamut
//! sources go through the editor's own conversion baked into a .cube (`ProxySpec::lut`,
//! razor-colorspace's `lut::cube`), applied with `lut3d` (tetrahedral), then scaled to BT.709
//! limited range and tagged BT.709. An 8-bit proxy never carries HLG or PQ tags.
//!
//! razor-media's `proxy_args` makes the same proxy (same size, same filter chain from
//! `razor_colorspace::lut::ffmpeg_filter`, same tags); the two must agree.

use razor_colorspace::{ColorSpace, ConversionParams, lut};
use razor_core::MediaInfo;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProxySpec {
    /// Pixels on the shorter side (saved settings from before this was the short side used
    /// the same number for the long side).
    #[serde(alias = "long_side")]
    pub short_side: u32,
    pub gop: u32,
    pub crf: u32,
    pub preset: String,
    pub audio_bitrate_k: u32,
}

impl Default for ProxySpec {
    fn default() -> Self {
        ProxySpec { short_side: 540, gop: 12, crf: 23, preset: "veryfast".into(), audio_bitrate_k: 128 }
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

    /// Output size for a source of this upright display size: the short side `short_side` (or
    /// the source's, never upscaled), aspect kept, both even. Same numbers as razor-media's
    /// `proxy_size`.
    pub fn size(&self, display_w: u32, display_h: u32) -> (u32, u32) {
        let (w, h) = (display_w.max(1) as f64, display_h.max(1) as f64);
        let k = (self.short_side as f64 / w.min(h)).min(1.0);
        let even = |x: f64| (((x * k) / 2.0).round() as u32 * 2).max(2);
        (even(w), even(h))
    }

    /// The conversion a proxy of a `source` clip bakes in: the editor's default into Rec.709
    /// (identity for Rec.709 sources).
    pub fn conversion(source: &ColorSpace) -> ConversionParams {
        razor_colorspace::conversion_for(source, &ColorSpace::REC709)
    }

    /// The .cube `ffmpeg_args` reads from its `lut_file` (None when the source is Rec.709).
    pub fn lut(source: &ColorSpace) -> Option<String> {
        let p = Self::conversion(source);
        (!p.is_identity()).then(|| lut::cube(&p, lut::DEFAULT_SIZE, "Razor proxy"))
    }

    /// Video filter chain (after FFmpeg's autorotate) for a source of upright display size
    /// `display_w` x `display_h` (0 x 0 when unknown).
    pub fn video_filter(&self, display_w: u32, display_h: u32, source: &ColorSpace, lut_file: &str) -> String {
        let size = (display_w > 0 && display_h > 0).then(|| self.size(display_w, display_h));
        if !Self::conversion(source).is_identity() {
            return lut::ffmpeg_filter(source, size, lut_file);
        }
        match size {
            Some((w, h)) => format!("scale={w}:{h}:flags=bicubic,format=yuv420p"),
            None => {
                let s = self.short_side;
                format!("scale=w='if(gt(iw,ih),-2,min({s},iw))':h='if(gt(iw,ih),min({s},ih),-2)':flags=bicubic,format=yuv420p")
            }
        }
    }

    /// Encoder color tags: BT.709 for converted proxies, the source's own otherwise.
    pub fn color_tags(source: &ColorSpace) -> Vec<String> {
        if !Self::conversion(source).is_identity() {
            return lut::FFMPEG_TAGS.iter().map(|s| s.to_string()).collect();
        }
        let range = if source.full_range { "pc" } else { "tv" };
        ["-color_primaries", source.primaries.ffmpeg_name(), "-color_trc", source.transfer.ffmpeg_name(), "-colorspace", source.matrix.ffmpeg_name(), "-color_range", range]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    /// FFmpeg arguments after `-i <input>`, ending with the output path. Progress goes to
    /// stdout (`-progress pipe:1`). `lut_file` must hold `lut(source)` when that's Some.
    pub fn ffmpeg_args(&self, display_w: u32, display_h: u32, source: &ColorSpace, lut_file: &str, output: &str) -> Vec<String> {
        let g = self.gop.to_string();
        let mut a: Vec<String> = [
            "-map", "0:v:0", "-map", "0:a:0?", "-vf", &self.video_filter(display_w, display_h, source, lut_file),
            "-c:v", "libx264", "-preset", &self.preset, "-crf", &self.crf.to_string(),
            "-g", &g, "-keyint_min", &g, "-sc_threshold", "0", "-bf", "0", "-tune", "fastdecode",
            "-pix_fmt", "yuv420p", "-fps_mode", "passthrough",
            "-c:a", "aac", "-b:a", &format!("{}k", self.audio_bitrate_k), "-ac", "2",
            "-map_metadata", "-1", "-movflags", "+faststart",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        a.extend(Self::color_tags(source));
        a.extend(["-progress", "pipe:1", "-nostats", output].iter().map(|s| s.to_string()));
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arg<'a>(a: &'a [String], flag: &str) -> Option<&'a str> {
        a.windows(2).find(|w| w[0] == flag).map(|w| w[1].as_str())
    }

    #[test]
    fn sizes_keep_aspect_and_short_side() {
        let s = ProxySpec::default();
        assert_eq!(s.size(1920, 1080), (960, 540));
        assert_eq!(s.size(1080, 1920), (540, 960));
        assert_eq!(s.size(3840, 2160), (960, 540));
        assert_eq!(s.size(1440, 1080), (720, 540));
        assert_eq!(s.size(320, 240), (320, 240));
        let a = s.ffmpeg_args(1920, 1080, &ColorSpace::REC709, "razor.cube", "out.mp4");
        assert_eq!(arg(&a, "-vf"), Some("scale=960:540:flags=bicubic,format=yuv420p"));
        assert!(a.windows(2).any(|w| w[0] == "-g" && w[1] == "12"));
        assert!(a.windows(2).any(|w| w[0] == "-bf" && w[1] == "0"));
        assert_eq!(a.last().unwrap(), "out.mp4");
        // Old saved settings still load.
        let old: ProxySpec = serde_json::from_str(r#"{"long_side":540,"gop":12,"crf":23,"preset":"veryfast","audio_bitrate_k":128}"#).unwrap();
        assert_eq!(old, ProxySpec::default());
    }

    #[test]
    fn sizes_match_razor_media() {
        // razor-media's proxy_size: short side 540, never upscaled, even numbers.
        let s = ProxySpec::default();
        for (w, h, want) in [(1920, 1080, (960, 540)), (1080, 1920, (540, 960)), (2160, 3840, (540, 960)), (640, 360, (640, 360)), (1440, 1080, (720, 540)), (4032, 3024, (720, 540))] {
            assert_eq!(s.size(w, h), want, "{w}x{h}");
        }
    }

    #[test]
    fn hdr_goes_through_the_lut_and_comes_out_bt709() {
        let s = ProxySpec::default();
        for src in [ColorSpace::BT2100_HLG, ColorSpace::BT2100_PQ] {
            let cube = ProxySpec::lut(&src).expect("HDR needs a LUT");
            assert!(cube.contains("LUT_3D_SIZE 65"));
            let a = s.ffmpeg_args(1080, 1920, &src, "razor.cube", "proxy.mp4");
            let vf = arg(&a, "-vf").unwrap();
            assert_eq!(vf, lut::ffmpeg_filter(&src, Some((540, 960)), "razor.cube"));
            assert!(vf.contains("lut3d=file=razor.cube:interp=tetrahedral"));
            let all = a.join(" ");
            assert!(!all.contains("zscale") && !all.contains("tonemap") && !all.contains("arib") && !all.contains("2084"), "{all}");
            assert_eq!((arg(&a, "-color_primaries"), arg(&a, "-color_trc"), arg(&a, "-colorspace"), arg(&a, "-color_range")), (Some("bt709"), Some("bt709"), Some("bt709"), Some("tv")));
        }
        assert!(ProxySpec::lut(&ColorSpace::REC709).is_none());
        let a = s.ffmpeg_args(1920, 1080, &ColorSpace::REC709, "razor.cube", "proxy.mp4");
        assert!(!arg(&a, "-vf").unwrap().contains("lut3d"));
        assert_eq!(arg(&a, "-color_trc"), Some("bt709"));
    }
}
