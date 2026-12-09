//! What export consumes. The compositor (razor-render) and the mixer (razor-audio) are written
//! in parallel, so export talks to them through these two traits. Adapters implement them in a
//! crate that sees both sides (razor-engine, razor-app or razor-cli).
//!
//! Contract for `FrameRenderer`:
//! - `render(time, target)` draws the sequence at sequence time `time` into `target`, scaled to
//!   exactly `target.width x target.height` (export already picked a size with the right aspect
//!   for letterbox or fill, so a renderer never has to letterbox).
//! - Rows are `target.stride` bytes apart. Write only `width * bytes_per_pixel` bytes per row:
//!   the rest of the row can belong to a letterbox border export filled in once.
//! - Pixels are straight (not premultiplied) alpha, display-referred Rec.709 / sRGB gamma, the
//!   same values the viewer shows. `Rgba8` is 4 x u8. `Rgba16` is 4 x u16 little endian, full
//!   range 0..65535 (only worth it for 10-bit masters: raw 16-bit readback is slow on the
//!   helper's GPU).
//! - `Nv12` is the fast path for 8-bit 4:2:0 outputs (every social preset): the GPU converts to
//!   YUV with `target.color` (matrix and range, see `rgb_to_yuv` for the exact math) and reads
//!   back 1.5 bytes per pixel. The Y plane starts at `data[0]`, one byte per pixel; the
//!   interleaved U,V plane starts at `data[uv_offset]`, `height / 2` rows of `width` bytes, same
//!   `stride`. Width and height are even. Chroma sits at the top-left of each 2x2 block
//!   (average the four pixels).
//! - Every renderer must write `Rgba8` (verification always uses it); `supports` opts in to the
//!   others.
//! - Called with strictly increasing times during an export, but stills and verification call it
//!   at arbitrary times, so it must also handle seeks.
//!
//! Contract for `AudioRenderer`:
//! - `render(start, out)` fills `out` (interleaved f32, `out.len() / channels()` frames) with the
//!   sequence mix starting at sample index `start` at `sample_rate()`. Sample `n` sits at sequence
//!   time `Time::from_samples(n, sample_rate())`.
//! - Export calls it with contiguous, increasing blocks, so a streaming mixer can keep state;
//!   a call whose `start` isn't the end of the previous block is a seek.

use crate::preset::{ColorTags, Matrix, Range};
use razor_core::Time;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PixelLayout {
    /// 4 x u8, R G B A.
    Rgba8,
    /// 4 x u16 little endian, R G B A, 0..65535.
    Rgba16,
    /// 8-bit Y plane plus interleaved half-resolution U,V plane.
    Nv12,
}

impl PixelLayout {
    /// Bytes per pixel in the first (or only) plane.
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            PixelLayout::Rgba8 => 4,
            PixelLayout::Rgba16 => 8,
            PixelLayout::Nv12 => 1,
        }
    }
}

/// Kr and Kb of a YUV matrix.
pub fn kr_kb(m: Matrix) -> (f64, f64) {
    match m {
        Matrix::Bt709 => (0.2126, 0.0722),
        Matrix::Bt601 => (0.299, 0.114),
        Matrix::Bt2020 => (0.2627, 0.0593),
    }
}

/// 8-bit RGB to 8-bit Y, U, V with these tags. The reference for GPU converters.
pub fn rgb_to_yuv(rgb: [u8; 3], c: ColorTags) -> [u8; 3] {
    let (kr, kb) = kr_kb(c.matrix);
    let [r, g, b] = rgb.map(|v| v as f64 / 255.0);
    let y = kr * r + (1.0 - kr - kb) * g + kb * b;
    let u = (b - y) / (2.0 * (1.0 - kb));
    let v = (r - y) / (2.0 * (1.0 - kr));
    let (ys, yo, cs) = match c.range {
        Range::Limited => (219.0, 16.0, 224.0),
        Range::Full => (255.0, 0.0, 255.0),
    };
    let q = |x: f64| x.round().clamp(0.0, 255.0) as u8;
    [q(yo + ys * y), q(128.0 + cs * u), q(128.0 + cs * v)]
}

/// The inverse of `rgb_to_yuv`.
pub fn yuv_to_rgb(yuv: [u8; 3], c: ColorTags) -> [u8; 3] {
    let (kr, kb) = kr_kb(c.matrix);
    let (ys, yo, cs) = match c.range {
        Range::Limited => (219.0, 16.0, 224.0),
        Range::Full => (255.0, 0.0, 255.0),
    };
    let y = (yuv[0] as f64 - yo) / ys;
    let u = (yuv[1] as f64 - 128.0) / cs;
    let v = (yuv[2] as f64 - 128.0) / cs;
    let r = y + 2.0 * (1.0 - kr) * v;
    let b = y + 2.0 * (1.0 - kb) * u;
    let g = (y - kr * r - kb * b) / (1.0 - kr - kb);
    [r, g, b].map(|x| (x * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// A frame buffer a renderer draws into. Borrowed from export's recycled buffers, so rendering
/// never allocates.
pub struct FrameTarget<'a> {
    pub width: u32,
    pub height: u32,
    /// Bytes from the start of one row to the next (both planes for `Nv12`).
    pub stride: usize,
    pub layout: PixelLayout,
    pub data: &'a mut [u8],
    /// `Nv12`: where the U,V plane's first row starts in `data`.
    pub uv_offset: usize,
    /// `Nv12`: the matrix and range to convert with.
    pub color: ColorTags,
}

impl<'a> FrameTarget<'a> {
    /// The bytes of row `y` that belong to the picture (the Y plane for `Nv12`).
    pub fn row_mut(&mut self, y: u32) -> &mut [u8] {
        let w = self.width as usize * self.layout.bytes_per_pixel();
        let s = y as usize * self.stride;
        &mut self.data[s..s + w]
    }
    pub fn row(&self, y: u32) -> &[u8] {
        let w = self.width as usize * self.layout.bytes_per_pixel();
        let s = y as usize * self.stride;
        &self.data[s..s + w]
    }
    /// `Nv12`: row `y` (0..height/2) of the U,V plane, `width` bytes.
    pub fn uv_row_mut(&mut self, y: u32) -> &mut [u8] {
        let s = self.uv_offset + y as usize * self.stride;
        &mut self.data[s..s + self.width as usize]
    }
    /// Fill the picture area with one 8-bit color (scaled up for Rgba16, converted for Nv12).
    pub fn fill(&mut self, rgba: [u8; 4]) {
        let layout = self.layout;
        if layout == PixelLayout::Nv12 {
            let [y, u, v] = rgb_to_yuv([rgba[0], rgba[1], rgba[2]], self.color);
            for r in 0..self.height {
                self.row_mut(r).fill(y);
            }
            for r in 0..self.height / 2 {
                for px in self.uv_row_mut(r).chunks_exact_mut(2) {
                    px.copy_from_slice(&[u, v]);
                }
            }
            return;
        }
        for y in 0..self.height {
            let row = self.row_mut(y);
            match layout {
                PixelLayout::Rgba8 => {
                    for px in row.chunks_exact_mut(4) {
                        px.copy_from_slice(&rgba);
                    }
                }
                PixelLayout::Rgba16 => {
                    let w = rgba.map(|c| (c as u16 * 257).to_le_bytes());
                    for px in row.chunks_exact_mut(8) {
                        for c in 0..4 {
                            px[c * 2..c * 2 + 2].copy_from_slice(&w[c]);
                        }
                    }
                }
                PixelLayout::Nv12 => unreachable!(),
            }
        }
    }
    /// Read one pixel as 8-bit RGBA.
    pub fn get8(&self, x: u32, y: u32) -> [u8; 4] {
        let bpp = self.layout.bytes_per_pixel();
        let i = y as usize * self.stride + x as usize * bpp;
        match self.layout {
            PixelLayout::Rgba8 => [self.data[i], self.data[i + 1], self.data[i + 2], self.data[i + 3]],
            PixelLayout::Rgba16 => {
                let c = |k: usize| (u16::from_le_bytes([self.data[i + k * 2], self.data[i + k * 2 + 1]]) >> 8) as u8;
                [c(0), c(1), c(2), c(3)]
            }
            PixelLayout::Nv12 => {
                let j = self.uv_offset + (y / 2) as usize * self.stride + (x / 2 * 2) as usize;
                let [r, g, b] = yuv_to_rgb([self.data[i], self.data[j], self.data[j + 1]], self.color);
                [r, g, b, 255]
            }
        }
    }
}

/// Draws sequence frames for export. See the module docs for the contract.
pub trait FrameRenderer {
    /// Whether this renderer can write `layout`. Every renderer writes `Rgba8`.
    fn supports(&self, layout: PixelLayout) -> bool {
        layout == PixelLayout::Rgba8
    }
    fn render(&mut self, time: Time, target: &mut FrameTarget<'_>) -> anyhow::Result<()>;
}

/// Mixes sequence audio for export. See the module docs for the contract.
pub trait AudioRenderer {
    fn sample_rate(&self) -> u32;
    fn channels(&self) -> u16;
    fn render(&mut self, start: i64, out: &mut [f32]) -> anyhow::Result<()>;
}

impl<T: FrameRenderer + ?Sized> FrameRenderer for &mut T {
    fn supports(&self, layout: PixelLayout) -> bool {
        (**self).supports(layout)
    }
    fn render(&mut self, time: Time, target: &mut FrameTarget<'_>) -> anyhow::Result<()> {
        (**self).render(time, target)
    }
}

impl<T: FrameRenderer + ?Sized> FrameRenderer for Box<T> {
    fn supports(&self, layout: PixelLayout) -> bool {
        (**self).supports(layout)
    }
    fn render(&mut self, time: Time, target: &mut FrameTarget<'_>) -> anyhow::Result<()> {
        (**self).render(time, target)
    }
}

impl<T: AudioRenderer + ?Sized> AudioRenderer for &mut T {
    fn sample_rate(&self) -> u32 {
        (**self).sample_rate()
    }
    fn channels(&self) -> u16 {
        (**self).channels()
    }
    fn render(&mut self, start: i64, out: &mut [f32]) -> anyhow::Result<()> {
        (**self).render(start, out)
    }
}

impl<T: AudioRenderer + ?Sized> AudioRenderer for Box<T> {
    fn sample_rate(&self) -> u32 {
        (**self).sample_rate()
    }
    fn channels(&self) -> u16 {
        (**self).channels()
    }
    fn render(&mut self, start: i64, out: &mut [f32]) -> anyhow::Result<()> {
        (**self).render(start, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bt709_limited_reference_values() {
        let c = ColorTags::default();
        assert_eq!(rgb_to_yuv([255, 255, 255], c), [235, 128, 128]);
        assert_eq!(rgb_to_yuv([0, 0, 0], c), [16, 128, 128]);
        assert_eq!(rgb_to_yuv([255, 0, 0], c), [63, 102, 240]);
        let full = ColorTags { range: Range::Full, ..c };
        assert_eq!(rgb_to_yuv([255, 255, 255], full), [255, 128, 128]);
    }

    #[test]
    fn yuv_round_trips_within_a_step() {
        for m in [Matrix::Bt709, Matrix::Bt601, Matrix::Bt2020] {
            for range in [Range::Limited, Range::Full] {
                let c = ColorTags { matrix: m, range };
                for rgb in [[10, 200, 30], [250, 120, 5], [128, 128, 128], [0, 0, 255]] {
                    let back = yuv_to_rgb(rgb_to_yuv(rgb, c), c);
                    for k in 0..3 {
                        assert!((back[k] as i32 - rgb[k] as i32).abs() <= 3, "{m:?} {range:?} {rgb:?} -> {back:?}");
                    }
                }
            }
        }
    }
}
