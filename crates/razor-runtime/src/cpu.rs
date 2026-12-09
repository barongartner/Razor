//! `CpuCompositor`: a stand-in for razor-render's GPU compositor, so playback runs end to end
//! before razor-render lands (and in headless tests). It draws only the top visible media
//! layer: razor-media's `RgbaConverter` turns the decoded frame upright (rotation applied) and
//! fits it inside the output, centered on the sequence background. No transforms, effects,
//! titles, transitions or captions.

use crate::decode::MediaFrame;
use crate::handle::{CpuFrame, Shared};
use image::{Rgba, RgbaImage};
use razor_core::{FrameGraph, Layer, LayerSource, MediaId, Time};
use razor_engine::{Compositor, DecodedFrame, FrameSet};
use razor_media::{RgbaConverter, fit_size};

/// Color of the offline slate (a missing frame in the source monitor).
pub const SLATE: [u8; 4] = [38, 38, 42, 255];

#[derive(Default)]
pub struct CpuCompositor {
    conv: RgbaConverter,
    /// Frames drawn (graph and single).
    pub frames: u64,
}

impl CpuCompositor {
    pub fn new() -> CpuCompositor {
        CpuCompositor::default()
    }

    /// `frame` fitted into `w` x `h` over `bg`.
    fn draw(&mut self, frame: Option<&MediaFrame>, w: u32, h: u32, bg: [u8; 4]) -> anyhow::Result<RgbaImage> {
        self.frames += 1;
        let Some(f) = frame else { return Ok(RgbaImage::from_pixel(w, h, Rgba(bg))) };
        let (dw, dh) = f.display_size;
        let (fw, fh) = fit_size(dw.max(1), dh.max(1), w, h);
        let img = self.conv.convert(&f.video, fw, fh)?;
        let alpha = f.video.layout.has_alpha();
        if fw == w && fh == h && !alpha {
            return Ok(img);
        }
        let mut canvas = RgbaImage::from_pixel(w, h, Rgba(bg));
        let (x0, y0) = ((w - fw) / 2, (h - fh) / 2);
        let row = fw as usize * 4;
        let stride = w as usize * 4;
        let dst = canvas.as_mut();
        let src = img.as_raw();
        for y in 0..fh as usize {
            let d = &mut dst[(y0 as usize + y) * stride + x0 as usize * 4..][..row];
            let s = &src[y * row..][..row];
            if alpha {
                for (dp, sp) in d.chunks_exact_mut(4).zip(s.chunks_exact(4)) {
                    let a = sp[3] as u32;
                    for c in 0..3 {
                        dp[c] = ((sp[c] as u32 * a + dp[c] as u32 * (255 - a) + 127) / 255) as u8;
                    }
                    dp[3] = dp[3].max(sp[3]);
                }
            } else {
                d.copy_from_slice(s);
            }
        }
        Ok(canvas)
    }
}

/// Output size of a graph at a preview scale (the engine's rounding).
pub fn scaled_size(w: u32, h: u32, scale: f32) -> (u32, u32) {
    (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1))
}

fn invisible(l: &Layer) -> bool {
    l.effect("razor.opacity").is_some_and(|e| e.params.contains_key("opacity") && e.f("opacity") <= 0.0)
}

fn layer_media(l: &Layer, out: &mut Vec<(MediaId, Time)>) {
    if invisible(l) {
        return;
    }
    match &l.source {
        LayerSource::Media { media, time, .. } => out.push((*media, *time)),
        LayerSource::Nested { graph } => media_top_down(&graph.layers, out),
        LayerSource::Transition { from, to, progress, .. } => {
            let (a, b) = if *progress < 0.5 { (from, to) } else { (to, from) };
            for side in [a, b].into_iter().flatten() {
                layer_media(side, out);
            }
        }
        _ => {}
    }
}

/// Media frames of `layers`, topmost first.
pub fn media_top_down(layers: &[Layer], out: &mut Vec<(MediaId, Time)>) {
    for l in layers.iter().rev() {
        layer_media(l, out);
    }
}

fn background(g: &FrameGraph) -> [u8; 4] {
    let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [c(g.background.r), c(g.background.g), c(g.background.b), 255]
}

impl Compositor for CpuCompositor {
    type Input = MediaFrame;
    type Output = CpuFrame;

    fn render(&mut self, graph: &FrameGraph, frames: &FrameSet<MediaFrame>, scale: f32) -> anyhow::Result<CpuFrame> {
        let (w, h) = scaled_size(graph.width, graph.height, scale);
        let mut list = Vec::new();
        media_top_down(&graph.layers, &mut list);
        let top = list.iter().find_map(|(m, t)| frames.get(*m, *t));
        Ok(Shared::new(self.draw(top.map(|d| &d.frame), w, h, background(graph))?))
    }

    fn render_single(&mut self, frame: Option<&DecodedFrame<MediaFrame>>, width: u32, height: u32) -> anyhow::Result<CpuFrame> {
        let bg = if frame.is_some() { [0, 0, 0, 255] } else { SLATE };
        Ok(Shared::new(self.draw(frame.map(|d| &d.frame), width.max(1), height.max(1), bg)?))
    }
}
