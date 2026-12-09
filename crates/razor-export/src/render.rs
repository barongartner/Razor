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
//!   range 0..65535 (ask for it with `supports` when the output is 10-bit so gradients don't band).
//! - Called with strictly increasing times during an export, but stills and verification call it
//!   at arbitrary times, so it must also handle seeks.
//!
//! Contract for `AudioRenderer`:
//! - `render(start, out)` fills `out` (interleaved f32, `out.len() / channels()` frames) with the
//!   sequence mix starting at sample index `start` at `sample_rate()`. Sample `n` sits at sequence
//!   time `Time::from_samples(n, sample_rate())`.
//! - Export calls it with contiguous, increasing blocks, so a streaming mixer can keep state;
//!   a call whose `start` isn't the end of the previous block is a seek.

use razor_core::Time;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PixelLayout {
    /// 4 x u8, R G B A.
    Rgba8,
    /// 4 x u16 little endian, R G B A, 0..65535.
    Rgba16,
}

impl PixelLayout {
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            PixelLayout::Rgba8 => 4,
            PixelLayout::Rgba16 => 8,
        }
    }
}

/// A frame buffer a renderer draws into. Borrowed from export's recycled buffers, so rendering
/// never allocates.
pub struct FrameTarget<'a> {
    pub width: u32,
    pub height: u32,
    /// Bytes from the start of one row to the next.
    pub stride: usize,
    pub layout: PixelLayout,
    pub data: &'a mut [u8],
}

impl<'a> FrameTarget<'a> {
    /// The bytes of row `y` that belong to the picture.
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
    /// Fill the picture area with one 8-bit color (scaled up for Rgba16).
    pub fn fill(&mut self, rgba: [u8; 4]) {
        let layout = self.layout;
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
