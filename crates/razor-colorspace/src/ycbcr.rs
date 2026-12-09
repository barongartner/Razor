//! Y'CbCr matrices (ffmpeg's "color space" / `colorspace` tag) and a CPU reference decode.

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum YuvMatrix {
    Bt709,
    /// BT.601 (ffmpeg bt470bg, smpte170m).
    Bt601,
    /// BT.2020 non-constant luminance (bt2020nc). Constant luminance (bt2020c) is rare enough
    /// that it's decoded as NCL too.
    Bt2020,
    Smpte240m,
    Fcc,
    YCgCo,
    /// Already RGB (gbr, PNG, ProRes 4444 RGB).
    Rgb,
}

impl YuvMatrix {
    /// From ffmpeg's `av_color_space_name`. None for empty/unknown.
    pub fn from_ffmpeg(name: &str) -> Option<YuvMatrix> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "bt709" => YuvMatrix::Bt709,
            "bt470bg" | "smpte170m" | "bt601" => YuvMatrix::Bt601,
            "bt2020nc" | "bt2020_ncl" | "bt2020c" | "bt2020_cl" | "bt2020" => YuvMatrix::Bt2020,
            "smpte240m" => YuvMatrix::Smpte240m,
            "fcc" => YuvMatrix::Fcc,
            "ycgco" | "ycocg" => YuvMatrix::YCgCo,
            "gbr" | "rgb" => YuvMatrix::Rgb,
            _ => return None,
        })
    }

    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            YuvMatrix::Bt709 => "bt709",
            YuvMatrix::Bt601 => "smpte170m",
            YuvMatrix::Bt2020 => "bt2020nc",
            YuvMatrix::Smpte240m => "smpte240m",
            YuvMatrix::Fcc => "fcc",
            YuvMatrix::YCgCo => "ycgco",
            YuvMatrix::Rgb => "gbr",
        }
    }

    /// (Kr, Kb). The render agent's convert shader takes exactly these. YCgCo and RGB have no
    /// Kr/Kb and report BT.709's (callers check `self` first).
    pub fn kr_kb(self) -> (f32, f32) {
        match self {
            YuvMatrix::Bt709 | YuvMatrix::YCgCo | YuvMatrix::Rgb => (0.2126, 0.0722),
            YuvMatrix::Bt601 => (0.299, 0.114),
            YuvMatrix::Bt2020 => (0.2627, 0.0593),
            YuvMatrix::Smpte240m => (0.212, 0.087),
            YuvMatrix::Fcc => (0.30, 0.11),
        }
    }

    /// Normalized code values (0..1 of the full code range, e.g. `v / 1023.0` for 10-bit) to
    /// non-linear R'G'B'. `full_range` false means studio swing (16..235 / 16..240 at 8 bits).
    /// Out-of-range results are kept (super-whites, super-blacks).
    pub fn to_rgb(self, y: f32, cb: f32, cr: f32, full_range: bool, bits: u32) -> [f32; 3] {
        let maxv = ((1u32 << bits) - 1) as f32;
        let k = (1u32 << (bits - 8)) as f32;
        let (y, cb, cr) = (y * maxv, cb * maxv, cr * maxv);
        let (yn, u, v) = if full_range {
            (y / maxv, (cb - 128.0 * k) / maxv, (cr - 128.0 * k) / maxv)
        } else {
            ((y - 16.0 * k) / (219.0 * k), (cb - 128.0 * k) / (224.0 * k), (cr - 128.0 * k) / (224.0 * k))
        };
        match self {
            YuvMatrix::Rgb => [v, yn, u], // gbr: Y plane is G, Cb is B, Cr is R
            YuvMatrix::YCgCo => {
                let t = yn - u;
                [t + v, yn + u, t - v]
            }
            _ => {
                let (kr, kb) = self.kr_kb();
                let kg = 1.0 - kr - kb;
                let r = yn + 2.0 * (1.0 - kr) * v;
                let b = yn + 2.0 * (1.0 - kb) * u;
                let g = (yn - kr * r - kb * b) / kg;
                [r, g, b]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limited_range_white_black_and_colors() {
        for m in [YuvMatrix::Bt709, YuvMatrix::Bt601, YuvMatrix::Bt2020] {
            // 10-bit studio white (940) and black (64), neutral chroma (512).
            let w = m.to_rgb(940.0 / 1023.0, 512.0 / 1023.0, 512.0 / 1023.0, false, 10);
            let b = m.to_rgb(64.0 / 1023.0, 512.0 / 1023.0, 512.0 / 1023.0, false, 10);
            for i in 0..3 {
                assert!((w[i] - 1.0).abs() < 1e-5 && b[i].abs() < 1e-5, "{m:?} {w:?} {b:?}");
            }
        }
        // 8-bit BT.709 limited red (BT.709 table): Y 63, Cb 102, Cr 240.
        let r = YuvMatrix::Bt709.to_rgb(63.0 / 255.0, 102.0 / 255.0, 240.0 / 255.0, false, 8);
        assert!((r[0] - 1.0).abs() < 0.01 && r[1].abs() < 0.01 && r[2].abs() < 0.01, "{r:?}");
        // Full range grey.
        let g = YuvMatrix::Bt601.to_rgb(128.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0, true, 8);
        assert!((g[0] - 128.0 / 255.0).abs() < 1e-6 && (g[2] - g[1]).abs() < 1e-6);
        assert_eq!(YuvMatrix::from_ffmpeg("bt2020nc"), Some(YuvMatrix::Bt2020));
        assert_eq!(YuvMatrix::from_ffmpeg("unknown"), None);
    }
}
