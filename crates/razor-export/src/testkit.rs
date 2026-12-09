//! Synthetic renderers for tests and for checking an export pipeline without the compositor:
//! a moving pattern that stamps its own frame number into the picture, a tone with timed
//! beeps, and a renderer that plays back a media file.

use crate::decode::VideoReader;
use crate::render::{AudioRenderer, FrameRenderer, FrameTarget, PixelLayout};
use anyhow::Result;
use razor_core::{Rate, Time};
use std::path::Path;

/// Bits in the frame-number strip.
pub const CODE_BITS: u32 = 16;

/// Moving gradients plus a 16-bit frame number drawn as black/white blocks across the top.
/// Frames listed in `flash` are white (the strip stays readable). `tamper` draws one frame
/// wrong on purpose (inverted), for testing that verification notices. `rgba16` and `nv12`
/// opt in to those layouts (NV12 converted on the CPU with `render::rgb_to_yuv`).
#[derive(Clone, Debug)]
pub struct TestPattern {
    pub rate: Rate,
    pub flash: Vec<i64>,
    pub tamper: Option<i64>,
    pub rgba16: bool,
    pub nv12: bool,
}

impl TestPattern {
    pub fn new(rate: Rate) -> TestPattern {
        TestPattern { rate, flash: Vec::new(), tamper: None, rgba16: false, nv12: false }
    }
    fn strip_h(h: u32) -> u32 {
        (h / 10).max(4)
    }
    /// The 8-bit RGBA pixel at (x, y) of frame `n` at `w` x `h`.
    pub fn pixel(&self, n: i64, x: u32, y: u32, w: u32, h: u32) -> [u8; 4] {
        let strip = TestPattern::strip_h(h);
        let bw = (w / CODE_BITS).max(1);
        let code = n as u32 & 0xffff;
        let mut px = if y < strip {
            let bit = (x / bw).min(CODE_BITS - 1);
            let on = code >> (CODE_BITS - 1 - bit) & 1 == 1;
            let v = if on { 235 } else { 16 };
            [v, v, v, 255]
        } else if self.flash.contains(&n) {
            [255, 255, 255, 255]
        } else {
            let r = tri(x * 510 / w + n as u32 * 6);
            let g = tri(y * 510 / h + n as u32 * 4);
            let b = tri(n as u32 * 10 + 60);
            [r, g, b, 255]
        };
        if self.tamper == Some(n) {
            px = [255 - px[0], 255 - px[1], 255 - px[2], 255];
        }
        px
    }
}

fn tri(v: u32) -> u8 {
    let v = v % 510;
    (if v < 255 { v } else { 510 - v }) as u8
}

impl FrameRenderer for TestPattern {
    fn supports(&self, layout: PixelLayout) -> bool {
        match layout {
            PixelLayout::Rgba8 => true,
            PixelLayout::Rgba16 => self.rgba16,
            PixelLayout::Nv12 => self.nv12,
        }
    }
    fn render(&mut self, time: Time, t: &mut FrameTarget<'_>) -> Result<()> {
        let n = time.frame_round(self.rate);
        let (w, h) = (t.width, t.height);
        let layout = t.layout;
        if layout == PixelLayout::Nv12 {
            let c = t.color;
            for y in 0..h {
                let row = t.row_mut(y);
                for x in 0..w {
                    let p = self.pixel(n, x, y, w, h);
                    row[x as usize] = crate::render::rgb_to_yuv([p[0], p[1], p[2]], c)[0];
                }
            }
            for y2 in 0..h / 2 {
                let row = t.uv_row_mut(y2);
                for x2 in 0..w / 2 {
                    let mut s = [0u32; 3];
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let p = self.pixel(n, x2 * 2 + dx, y2 * 2 + dy, w, h);
                        for k in 0..3 {
                            s[k] += p[k] as u32;
                        }
                    }
                    let avg = s.map(|v| ((v + 2) / 4) as u8);
                    let yuv = crate::render::rgb_to_yuv(avg, c);
                    row[x2 as usize * 2] = yuv[1];
                    row[x2 as usize * 2 + 1] = yuv[2];
                }
            }
            return Ok(());
        }
        for y in 0..h {
            let row = t.row_mut(y);
            for x in 0..w {
                let px = self.pixel(n, x, y, w, h);
                match layout {
                    PixelLayout::Rgba8 => row[x as usize * 4..x as usize * 4 + 4].copy_from_slice(&px),
                    PixelLayout::Rgba16 => {
                        for c in 0..4 {
                            let v = (px[c] as u16 * 257).to_le_bytes();
                            let i = x as usize * 8 + c * 2;
                            row[i..i + 2].copy_from_slice(&v);
                        }
                    }
                    PixelLayout::Nv12 => unreachable!(),
                }
            }
        }
        Ok(())
    }
}

/// Read the frame number back out of an RGBA8 picture drawn by `TestPattern`.
pub fn read_code(rgba: &[u8], stride: usize, w: u32, h: u32) -> u32 {
    let bw = (w / CODE_BITS).max(1);
    let y = TestPattern::strip_h(h) / 2;
    let mut code = 0;
    for bit in 0..CODE_BITS {
        let x = bit * bw + bw / 2;
        let i = y as usize * stride + x as usize * 4;
        let luma = (rgba[i] as u32 + rgba[i + 1] as u32 + rgba[i + 2] as u32) / 3;
        code = code << 1 | (luma > 128) as u32;
    }
    code
}

/// Mean luma of an RGBA8 picture below the code strip (flash detection).
pub fn body_luma(rgba: &[u8], stride: usize, w: u32, h: u32) -> f64 {
    let y0 = TestPattern::strip_h(h) + 2;
    let mut sum = 0u64;
    let mut n = 0u64;
    for y in (y0..h).step_by(4) {
        for x in (0..w).step_by(4) {
            let i = y as usize * stride + x as usize * 4;
            sum += (rgba[i] as u64 + rgba[i + 1] as u64 + rgba[i + 2] as u64) / 3;
            n += 1;
        }
    }
    if n == 0 { 0.0 } else { sum as f64 / n as f64 }
}

/// A quiet sine with loud beeps at given times (A/V sync tests line a beep up with a flash).
#[derive(Clone, Debug)]
pub struct ToneRenderer {
    pub sample_rate: u32,
    pub channels: u16,
    pub freq: f64,
    pub amp: f32,
    /// (start, duration) of each beep, sequence time.
    pub beeps: Vec<(Time, Time)>,
    pub beep_freq: f64,
    pub beep_amp: f32,
}

impl ToneRenderer {
    pub fn sine(sample_rate: u32, channels: u16) -> ToneRenderer {
        ToneRenderer { sample_rate, channels, freq: 440.0, amp: 0.2, beeps: Vec::new(), beep_freq: 1000.0, beep_amp: 0.8 }
    }
    /// Silence except for the beeps.
    pub fn beeps(sample_rate: u32, channels: u16, beeps: Vec<(Time, Time)>) -> ToneRenderer {
        ToneRenderer { amp: 0.0, beeps, ..ToneRenderer::sine(sample_rate, channels) }
    }
}

impl AudioRenderer for ToneRenderer {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    fn channels(&self) -> u16 {
        self.channels
    }
    fn render(&mut self, start: i64, out: &mut [f32]) -> Result<()> {
        let ch = self.channels as usize;
        let sr = self.sample_rate as f64;
        let beeps: Vec<(i64, i64)> = self.beeps.iter().map(|(s, d)| (s.samples(self.sample_rate), (*s + *d).samples(self.sample_rate))).collect();
        for (i, frame) in out.chunks_exact_mut(ch).enumerate() {
            let n = start + i as i64;
            let t = n as f64 / sr;
            let mut v = self.amp * (std::f64::consts::TAU * self.freq * t).sin() as f32;
            if beeps.iter().any(|&(a, b)| n >= a && n < b) {
                v += self.beep_amp * (std::f64::consts::TAU * self.beep_freq * t).sin() as f32;
            }
            frame.fill(v);
        }
        Ok(())
    }
}

/// Plays a media file back as the "sequence": sequence time t shows the file at t + offset.
/// Stands in for the compositor in smart-render tests.
pub struct MediaRenderer {
    reader: VideoReader,
    pub offset: f64,
}

impl MediaRenderer {
    pub fn open(path: &Path) -> Result<MediaRenderer> {
        Ok(MediaRenderer { reader: VideoReader::open(path)?, offset: 0.0 })
    }
}

impl FrameRenderer for MediaRenderer {
    fn render(&mut self, time: Time, t: &mut FrameTarget<'_>) -> Result<()> {
        self.reader.seek(time.secs() + self.offset)?;
        let (w, h, s) = (t.width, t.height, t.stride);
        self.reader.to_rgba(w, h, t.data, s)
    }
}

/// Find the first sample (interleaved, channel 0) where |x| exceeds `level`.
pub fn onset(samples: &[f32], channels: u16, level: f32) -> Option<usize> {
    samples.chunks_exact(channels.max(1) as usize).position(|f| f[0].abs() > level)
}

/// A stand-in compositor for cuts-only timelines: draws the top layer of each frame when it's
/// a media clip (decoded from the file, scaled to the target), black otherwise. Enough for
/// testing export of real edits without razor-render.
pub struct CutsRenderer {
    project: razor_core::Project,
    seq: razor_core::SequenceId,
    readers: std::collections::HashMap<razor_core::MediaId, VideoReader>,
}

impl CutsRenderer {
    pub fn new(project: razor_core::Project, seq: razor_core::SequenceId) -> CutsRenderer {
        CutsRenderer { project, seq, readers: Default::default() }
    }
}

impl FrameRenderer for CutsRenderer {
    fn render(&mut self, time: Time, t: &mut FrameTarget<'_>) -> Result<()> {
        let g = razor_core::resolve_frame(&self.project, self.seq, time);
        let top = g.as_ref().and_then(|g| g.layers.last());
        let Some(razor_core::LayerSource::Media { media, time: src, .. }) = top.map(|l| &l.source) else {
            t.fill([0, 0, 0, 255]);
            return Ok(());
        };
        if !self.readers.contains_key(media) {
            let m = self.project.media(*media).ok_or_else(|| anyhow::anyhow!("missing media {media}"))?;
            self.readers.insert(*media, VideoReader::open(Path::new(&m.path))?);
        }
        let r = self.readers.get_mut(media).unwrap();
        r.seek(src.secs())?;
        let (w, h, s) = (t.width, t.height, t.stride);
        r.to_rgba(w, h, t.data, s)
    }
}
