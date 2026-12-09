//! `ColorSpace`: what a clip's pixels mean, from its ffmpeg tags, with the same guesses the big
//! editors make when tags are missing.

use crate::primaries::Primaries;
use crate::transfer::Transfer;
use crate::ycbcr::YuvMatrix;
use razor_core::VideoInfo;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ColorSpace {
    pub primaries: Primaries,
    pub transfer: Transfer,
    pub matrix: YuvMatrix,
    pub full_range: bool,
}

impl ColorSpace {
    /// Razor's working space and export space: Rec.709, BT.1886 gamma 2.4, limited range.
    pub const REC709: ColorSpace = ColorSpace { primaries: Primaries::Bt709, transfer: Transfer::Bt709, matrix: YuvMatrix::Bt709, full_range: false };
    /// sRGB stills.
    pub const SRGB: ColorSpace = ColorSpace { primaries: Primaries::Bt709, transfer: Transfer::Srgb, matrix: YuvMatrix::Rgb, full_range: true };
    /// iPhone HDR video: BT.2020, HLG, 10-bit limited range.
    pub const BT2100_HLG: ColorSpace = ColorSpace { primaries: Primaries::Bt2020, transfer: Transfer::Hlg, matrix: YuvMatrix::Bt2020, full_range: false };
    /// HDR10.
    pub const BT2100_PQ: ColorSpace = ColorSpace { primaries: Primaries::Bt2020, transfer: Transfer::Pq, matrix: YuvMatrix::Bt2020, full_range: false };

    /// From ffmpeg's names (`av_color_primaries_name`, `av_color_transfer_name`,
    /// `av_color_space_name`; empty or "unknown" when untagged). Missing tags are guessed:
    /// - matrix: BT.2020 when the primaries are BT.2020, RGB for RGB pixel formats, BT.601 for
    ///   SD sizes (up to 720x576), BT.709 otherwise (what ffmpeg and Premiere assume).
    /// - primaries: BT.2020 when the matrix is BT.2020, else BT.709.
    /// - transfer: sRGB for RGB stills, else BT.709. An untagged file is never treated as HDR
    ///   (the per-clip override is the way to force it).
    pub fn from_ffmpeg(primaries: &str, transfer: &str, matrix: &str, full_range: bool, hint: Hint) -> ColorSpace {
        let p = Primaries::from_ffmpeg(primaries);
        let m = YuvMatrix::from_ffmpeg(matrix);
        let t = Transfer::from_ffmpeg(transfer);
        let matrix = m.unwrap_or(if hint.rgb {
            YuvMatrix::Rgb
        } else if p == Some(Primaries::Bt2020) {
            YuvMatrix::Bt2020
        } else if hint.width > 0 && hint.width <= 720 && hint.height <= 576 {
            YuvMatrix::Bt601
        } else {
            YuvMatrix::Bt709
        });
        let primaries = p.unwrap_or(if matrix == YuvMatrix::Bt2020 { Primaries::Bt2020 } else { Primaries::Bt709 });
        let transfer = t.unwrap_or(if hint.rgb && hint.still { Transfer::Srgb } else { Transfer::Bt709 });
        ColorSpace { primaries, transfer, matrix, full_range: full_range || matrix == YuvMatrix::Rgb }
    }

    /// From a probed `VideoInfo` (razor-media fills the color strings with ffmpeg's names).
    pub fn from_video_info(v: &VideoInfo) -> ColorSpace {
        let pf = v.pix_fmt.to_ascii_lowercase();
        let rgb = ["rgb", "bgr", "gbr", "argb", "abgr", "rgba", "bgra", "pal8", "gray", "ya8", "ya16"].iter().any(|k| pf.starts_with(k));
        let codec = v.codec.to_ascii_lowercase();
        let still = matches!(codec.as_str(), "png" | "mjpeg" | "jpegls" | "webp" | "bmp" | "tiff" | "gif" | "heic" | "hevc_image" | "avif" | "jpegxl" | "qoi" | "targa")
            || (codec == "hevc" && v.rate.num == 0);
        let hint = Hint { width: v.width, height: v.height, rgb, still: still || rgb };
        ColorSpace::from_ffmpeg(&v.color_primaries, &v.color_transfer, &v.color_matrix, v.full_range || pf.starts_with("yuvj"), hint)
    }

    pub fn is_hdr(&self) -> bool {
        self.transfer.is_hdr()
    }

    /// Short name for the UI: "Rec.709", "Rec.2100 HLG", "Display P3".
    pub fn describe(&self) -> String {
        let p = match self.primaries {
            Primaries::Bt709 => "Rec.709",
            Primaries::Bt2020 => {
                if self.is_hdr() {
                    "Rec.2100"
                } else {
                    "Rec.2020"
                }
            }
            Primaries::DisplayP3 => "Display P3",
            Primaries::DciP3 => "DCI-P3",
            Primaries::Bt601_625 => "Rec.601 PAL",
            Primaries::Bt601_525 => "Rec.601 NTSC",
            Primaries::Bt470M => "BT.470 M",
            Primaries::Ebu3213 => "EBU 3213",
        };
        match self.transfer {
            Transfer::Hlg => format!("{p} HLG"),
            Transfer::Pq => format!("{p} PQ"),
            Transfer::Srgb if self.primaries == Primaries::Bt709 => "sRGB".into(),
            Transfer::Linear => format!("{p} linear"),
            _ => p.into(),
        }
    }
}

/// What the probe knows besides the tags, for guessing.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Hint {
    pub width: u32,
    pub height: u32,
    /// RGB pixel format (no Y'CbCr matrix).
    pub rgb: bool,
    /// A still image rather than video.
    pub still: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::Rate;

    fn info(prim: &str, trc: &str, spc: &str, pix: &str, codec: &str, w: u32, h: u32) -> VideoInfo {
        VideoInfo {
            width: w,
            height: h,
            rate: Rate::FPS_30,
            codec: codec.into(),
            pix_fmt: pix.into(),
            color_primaries: prim.into(),
            color_transfer: trc.into(),
            color_matrix: spc.into(),
            ..Default::default()
        }
    }

    #[test]
    fn iphone_tags() {
        // What ffprobe reports for Baron's iPhone 17 HDR clip (IMG_1223).
        let hlg = ColorSpace::from_video_info(&info("bt2020", "arib-std-b67", "bt2020nc", "yuv420p10le", "hevc", 1920, 1080));
        assert_eq!(hlg, ColorSpace::BT2100_HLG);
        assert!(hlg.is_hdr());
        assert_eq!(hlg.describe(), "Rec.2100 HLG");
        // iPhone SDR screen recordings and some exports: bt709 transfer with Display P3 primaries.
        let p3 = ColorSpace::from_video_info(&info("smpte432", "bt709", "bt709", "yuv420p", "hevc", 1920, 1080));
        assert_eq!(p3.primaries, Primaries::DisplayP3);
        assert!(!p3.is_hdr());
        // Untagged 1080p H.264 and SD.
        assert_eq!(ColorSpace::from_video_info(&info("", "", "", "yuv420p", "h264", 1920, 1080)), ColorSpace::REC709);
        assert_eq!(ColorSpace::from_video_info(&info("", "", "", "yuv420p", "mpeg2video", 720, 480)).matrix, YuvMatrix::Bt601);
        // Only the matrix tagged (the test library's "iPhone HEVC 4K Vertical.mov").
        let m = ColorSpace::from_video_info(&info("", "", "bt2020nc", "yuv420p10le", "hevc", 3840, 2160));
        assert_eq!((m.primaries, m.transfer), (Primaries::Bt2020, Transfer::Bt709));
        // PNG stills are sRGB, full range.
        let png = ColorSpace::from_video_info(&info("", "", "", "rgba", "png", 3840, 2160));
        assert_eq!(png, ColorSpace::SRGB);
        assert_eq!(png.describe(), "sRGB");
        // Full range from the yuvj pixel formats.
        assert!(ColorSpace::from_video_info(&info("bt709", "bt709", "bt709", "yuvj420p", "h264", 1080, 1350)).full_range);
    }
}
