//! The CPU-side picture the renderer uploads. Plain data borrowed from whoever decoded it
//! (razor-media's `VideoFrame` maps onto this field for field), so uploading never copies on
//! the CPU.

/// Pixel layouts the uploader understands. Strides are in bytes.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    /// Y plane, then interleaved UV at half width and half height (8-bit).
    Nv12,
    /// Like NV12 with 16-bit samples, the 10 significant bits at the top (VideoToolbox, D3D11VA).
    P010,
    /// Three planes, chroma at half width and half height, 8-bit.
    Yuv420p,
    /// Three planes, 4:2:0, 16-bit little-endian samples holding 10-bit values (yuv420p10le).
    Yuv420p10,
    /// Three planes, chroma at half width, full height, 8-bit.
    Yuv422p,
    /// 4:2:2 with 10-bit values in 16-bit samples (ProRes, DNxHR: yuv422p10le).
    Yuv422p10,
    /// Three full-size planes, 8-bit.
    Yuv444p,
    /// 4:4:4 with 10-bit values in 16-bit samples.
    Yuv444p10,
    /// Packed R, G, B, A bytes, straight alpha (stills, PNG).
    Rgba,
    /// Packed B, G, R, A bytes, straight alpha (Windows capture, some decoders).
    Bgra,
    /// One 8-bit luma plane.
    Gray,
}

impl PixelFormat {
    pub fn planes(self) -> usize {
        match self {
            PixelFormat::Nv12 | PixelFormat::P010 => 2,
            PixelFormat::Rgba | PixelFormat::Bgra | PixelFormat::Gray => 1,
            _ => 3,
        }
    }
    /// Chroma subsampling divisors (x, y).
    pub fn chroma_div(self) -> (u32, u32) {
        match self {
            PixelFormat::Nv12 | PixelFormat::P010 | PixelFormat::Yuv420p | PixelFormat::Yuv420p10 => (2, 2),
            PixelFormat::Yuv422p | PixelFormat::Yuv422p10 => (2, 1),
            _ => (1, 1),
        }
    }
    /// Bytes per sample in the luma plane.
    pub fn sample_bytes(self) -> usize {
        match self {
            PixelFormat::P010 | PixelFormat::Yuv420p10 | PixelFormat::Yuv422p10 | PixelFormat::Yuv444p10 => 2,
            _ => 1,
        }
    }
    /// Significant bits per sample.
    pub fn bits(self) -> u32 {
        if self.sample_bytes() == 2 { 10 } else { 8 }
    }
    pub fn is_rgb(self) -> bool {
        matches!(self, PixelFormat::Rgba | PixelFormat::Bgra)
    }
    /// Size in samples of plane `i` for a `w` x `h` frame.
    pub fn plane_size(self, i: usize, w: u32, h: u32) -> (u32, u32) {
        if i == 0 || self.is_rgb() || self == PixelFormat::Gray {
            return (w, h);
        }
        let (dx, dy) = self.chroma_div();
        (w.div_ceil(dx), h.div_ceil(dy))
    }
    /// Bytes per texel of plane `i` (interleaved UV counts both channels).
    pub fn texel_bytes(self, i: usize) -> usize {
        match self {
            PixelFormat::Rgba | PixelFormat::Bgra => 4,
            PixelFormat::Nv12 if i == 1 => 2,
            PixelFormat::P010 if i == 1 => 4,
            _ => self.sample_bytes(),
        }
    }
}

/// YUV to RGB matrix.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum ColorMatrix {
    /// SD and most JPEGs.
    Bt601,
    /// HD video (the default when a file doesn't say).
    #[default]
    Bt709,
    /// UHD and iPhone HDR.
    Bt2020,
}

impl ColorMatrix {
    /// Kr and Kb luma coefficients.
    pub fn coeffs(self) -> (f32, f32) {
        match self {
            ColorMatrix::Bt601 => (0.299, 0.114),
            ColorMatrix::Bt709 => (0.2126, 0.0722),
            ColorMatrix::Bt2020 => (0.2627, 0.0593),
        }
    }
    /// From FFmpeg's color space names ("bt709", "bt2020nc", "smpte170m", ...).
    pub fn from_name(s: &str) -> ColorMatrix {
        let s = s.to_ascii_lowercase();
        if s.contains("2020") {
            ColorMatrix::Bt2020
        } else if s.contains("601") || s.contains("170m") || s.contains("470bg") || s.contains("fcc") {
            ColorMatrix::Bt601
        } else {
            ColorMatrix::Bt709
        }
    }
}

/// Transfer function of the source. HDR sources are tone mapped to SDR Rec.709 on upload,
/// because Razor's frames are display-referred SDR (see razor-gpu).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Transfer {
    #[default]
    Sdr,
    /// ARIB STD-B67 (iPhone HDR video).
    Hlg,
    /// SMPTE ST 2084.
    Pq,
}

impl Transfer {
    /// From FFmpeg's transfer names ("arib-std-b67", "smpte2084", "bt709", ...).
    pub fn from_name(s: &str) -> Transfer {
        let s = s.to_ascii_lowercase();
        if s.contains("b67") || s.contains("hlg") {
            Transfer::Hlg
        } else if s.contains("2084") || s.contains("pq") {
            Transfer::Pq
        } else {
            Transfer::Sdr
        }
    }
}

/// Clockwise quarter turns needed to show the picture upright (iPhone rotation side data).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Rotation {
    #[default]
    R0,
    R90,
    R180,
    R270,
}

impl Rotation {
    /// From degrees clockwise (`VideoInfo::rotation`); anything else snaps to the nearest quarter.
    pub fn from_degrees(d: i32) -> Rotation {
        match ((d as f64 / 90.0).round() as i32).rem_euclid(4) {
            1 => Rotation::R90,
            2 => Rotation::R180,
            3 => Rotation::R270,
            _ => Rotation::R0,
        }
    }
    pub fn quarter_turns(self) -> u32 {
        self as u32
    }
    /// Upright size of a stored `w` x `h` picture.
    pub fn display_size(self, w: u32, h: u32) -> (u32, u32) {
        match self {
            Rotation::R90 | Rotation::R270 => (h, w),
            _ => (w, h),
        }
    }
}

/// One decoded picture in CPU memory.
#[derive(Copy, Clone, Debug)]
pub struct CpuFrame<'a> {
    pub format: PixelFormat,
    /// Stored (coded) size, before rotation.
    pub width: u32,
    pub height: u32,
    /// Plane data; unused planes are empty slices.
    pub planes: [&'a [u8]; 3],
    /// Bytes per row of each plane.
    pub strides: [usize; 3],
    pub matrix: ColorMatrix,
    /// True for full-range (JPEG) levels, false for limited (16..235) video levels.
    pub full_range: bool,
    pub transfer: Transfer,
    pub rotation: Rotation,
}

impl<'a> CpuFrame<'a> {
    /// Upright size after rotation.
    pub fn display_size(&self) -> (u32, u32) {
        self.rotation.display_size(self.width, self.height)
    }
    /// Checks that every plane is big enough for its size and stride.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.width > 0 && self.height > 0, "empty frame");
        for i in 0..self.format.planes() {
            let (w, h) = self.format.plane_size(i, self.width, self.height);
            let row = w as usize * self.format.texel_bytes(i);
            anyhow::ensure!(self.strides[i] >= row, "plane {i}: stride {} < row {}", self.strides[i], row);
            let need = self.strides[i] * (h as usize - 1) + row;
            anyhow::ensure!(self.planes[i].len() >= need, "plane {i}: {} bytes, need {}", self.planes[i].len(), need);
        }
        Ok(())
    }
    /// A tightly packed RGBA frame (tests, stills).
    pub fn rgba(width: u32, height: u32, data: &'a [u8]) -> CpuFrame<'a> {
        CpuFrame {
            format: PixelFormat::Rgba,
            width,
            height,
            planes: [data, &[], &[]],
            strides: [width as usize * 4, 0, 0],
            matrix: ColorMatrix::Bt709,
            full_range: true,
            transfer: Transfer::Sdr,
            rotation: Rotation::R0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plane_geometry() {
        assert_eq!(PixelFormat::Nv12.plane_size(1, 1921, 1081), (961, 541));
        assert_eq!(PixelFormat::Nv12.texel_bytes(1), 2);
        assert_eq!(PixelFormat::P010.texel_bytes(1), 4);
        assert_eq!(PixelFormat::Yuv422p10.plane_size(2, 1920, 1080), (960, 1080));
        assert_eq!(PixelFormat::Yuv444p.plane_size(1, 64, 32), (64, 32));
        assert_eq!(Rotation::from_degrees(-90), Rotation::R270);
        assert_eq!(Rotation::from_degrees(90).display_size(1920, 1080), (1080, 1920));
        assert_eq!(ColorMatrix::from_name("bt2020nc"), ColorMatrix::Bt2020);
        assert_eq!(ColorMatrix::from_name("smpte170m"), ColorMatrix::Bt601);
        assert_eq!(Transfer::from_name("arib-std-b67"), Transfer::Hlg);
    }

    #[test]
    fn validate_catches_short_planes() {
        let y = vec![0u8; 16 * 8];
        let uv = vec![0u8; 16 * 4 - 1];
        let f = CpuFrame {
            format: PixelFormat::Nv12,
            width: 16,
            height: 8,
            planes: [&y, &uv, &[]],
            strides: [16, 16, 0],
            matrix: ColorMatrix::Bt709,
            full_range: false,
            transfer: Transfer::Sdr,
            rotation: Rotation::R0,
        };
        assert!(f.validate().is_err());
    }
}
