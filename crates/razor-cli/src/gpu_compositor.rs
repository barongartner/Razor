//! razor-render's GPU compositor behind razor-export's `FrameRenderer`, for exports and stills
//! on the helper (HD 8570 over Vulkan).
//!
//! Per frame: resolve the sequence, decode every media frame the graph draws with razor-media
//! (one decoder per clip on screen, `media_frames`), upload each through razor-render's
//! `Uploader` (YUV to RGB, rotation and the HDR tone map run on the GPU), composite with
//! `Renderer` (razor-fx and razor-color passes, transitions and generators registered), and
//! read back:
//! - `Nv12` for 8-bit 4:2:0 outputs (every social preset): converted on the GPU with the
//!   output's matrix and range, 1.5 bytes a pixel, what x264 takes without another swscale,
//! - `Rgba8` otherwise and for verification.
//!
//! A clip's uploaded picture is kept while the clip stays on screen and its frame doesn't
//! change (stills, slow motion, 24p in 30p), so nothing is decoded or uploaded twice.
//!
//! GPU errors (validation, out of memory, device lost) end the frame with an error instead of
//! a silently wrong picture.

use crate::gpu::GpuCtx;
use crate::media_frames::{MediaDecoders, needs};
use anyhow::{Result, anyhow, bail};
use razor_core::{FrameGraph, MediaId, Project, SequenceId, Time, resolve_frame};
use razor_export::preset::{Matrix, Range};
use razor_export::{FrameRenderer, FrameTarget, PixelLayout};
use razor_gpu::{Frame, Gpu};
use razor_media::{RgbaConverter, VideoFrame};
use razor_render::{ColorMatrix, CpuFrame, FrameSources, PixelFormat, Renderer, Rotation, Transfer, Uploader};
use std::collections::HashMap;
use std::time::Instant;

/// Seconds spent so far.
#[derive(Copy, Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct GpuStats {
    pub frames: u64,
    pub decode_s: f64,
    /// Plane uploads and the convert pass (CPU side of it).
    pub upload_s: f64,
    /// Recording and submitting the composite.
    pub composite_s: f64,
    /// Waiting for the GPU and copying the readback.
    pub readback_s: f64,
    pub uploads: u64,
    pub decoders_opened: u64,
}

/// One clip's picture on the GPU.
struct Uploaded {
    /// pts of the decoded frame it holds.
    pts: Time,
    frame: Frame,
}

/// What the compositor asks for: the frame each (media, source time) of this graph maps to.
struct Sources<'a> {
    uploaded: &'a HashMap<(MediaId, u64), Uploaded>,
    index: HashMap<(MediaId, Time), (MediaId, u64)>,
}

impl FrameSources for Sources<'_> {
    fn frame(&self, media: MediaId, time: Time) -> Option<&Frame> {
        self.index.get(&(media, time)).and_then(|k| self.uploaded.get(k)).map(|u| &u.frame)
    }
}

/// razor-media's frame as razor-render's upload input, or None for layouts razor-render
/// doesn't take directly (16-bit gray, 12-bit and 16-bit YUV): those go up as RGBA.
pub fn cpu_frame(f: &VideoFrame) -> Option<CpuFrame<'_>> {
    use razor_media::PixelLayout as L;
    let format = match (f.layout, f.bit_depth) {
        (L::Nv12, 8) => PixelFormat::Nv12,
        (L::P010, _) => PixelFormat::P010,
        (L::Yuv420p, 8) => PixelFormat::Yuv420p,
        (L::Yuv422p, 8) => PixelFormat::Yuv422p,
        (L::Yuv444p, 8) => PixelFormat::Yuv444p,
        (L::Yuv420p16, 10) => PixelFormat::Yuv420p10,
        (L::Yuv422p16, 10) => PixelFormat::Yuv422p10,
        (L::Yuv444p16, 10) => PixelFormat::Yuv444p10,
        (L::Rgba, _) => PixelFormat::Rgba,
        (L::Bgra, _) => PixelFormat::Bgra,
        (L::Gray, 8) => PixelFormat::Gray,
        _ => return None,
    };
    let mut planes: [&[u8]; 3] = [&[], &[], &[]];
    let mut strides = [0usize; 3];
    for i in 0..f.plane_count().min(3) {
        let p = f.plane(i);
        planes[i] = p.data;
        strides[i] = p.stride;
    }
    let matrix = match f.color.matrix {
        razor_media::Matrix::Bt601 => ColorMatrix::Bt601,
        razor_media::Matrix::Bt2020Ncl => ColorMatrix::Bt2020,
        _ => ColorMatrix::Bt709,
    };
    let transfer = match f.color.transfer {
        razor_media::Transfer::Hlg => Transfer::Hlg,
        razor_media::Transfer::Pq => Transfer::Pq,
        _ => Transfer::Sdr,
    };
    Some(CpuFrame {
        format,
        width: f.width,
        height: f.height,
        planes,
        strides,
        matrix,
        full_range: f.color.full_range,
        transfer,
        rotation: Rotation::from_degrees(f.rotation),
    })
}

pub struct GpuFrameRenderer {
    project: Project,
    sequence: SequenceId,
    ctx: GpuCtx,
    gpu: Gpu,
    renderer: Renderer,
    uploader: Uploader,
    decoders: MediaDecoders,
    uploaded: HashMap<(MediaId, u64), Uploaded>,
    rgba: RgbaConverter,
    pub stats: GpuStats,
    /// Seconds spent inside `render`.
    pub render_s: f64,
}

impl GpuFrameRenderer {
    /// razor-render on the device razor-cli opened, with razor-fx, razor-fx-extra and razor-color registered.
    pub fn new(ctx: GpuCtx, project: Project, sequence: SequenceId) -> GpuFrameRenderer {
        let gpu = Gpu { device: ctx.device.clone(), queue: ctx.queue.clone(), adapter_info: ctx.info.clone() };
        let mut renderer = Renderer::new(&gpu);
        renderer.add_video_passes(razor_fx::passes(&gpu));
        renderer.add_video_passes(razor_color::passes(&gpu));
        renderer.add_transitions(razor_fx::transitions(&gpu));
        renderer.add_generators(razor_fx::generators(&gpu));
        renderer.add_video_passes(razor_fx_extra::passes(&gpu));
        renderer.add_transitions(razor_fx_extra::transitions(&gpu));
        renderer.add_generators(razor_fx_extra::generators(&gpu));
        // Titles must not come out in a fallback font because the fonts were still loading.
        renderer.wait_fonts();
        let uploader = Uploader::new(&gpu);
        let decoders = MediaDecoders::new(&project);
        GpuFrameRenderer {
            project,
            sequence,
            ctx,
            gpu,
            renderer,
            uploader,
            decoders,
            uploaded: HashMap::new(),
            rgba: RgbaConverter::new(),
            stats: GpuStats::default(),
            render_s: 0.0,
        }
    }

    pub fn adapter(&self) -> String {
        self.ctx.info.name.clone()
    }

    fn check_gpu(&self) -> Result<()> {
        let errs = self.ctx.take_errors();
        if errs.is_empty() { Ok(()) } else { bail!("the GPU reported: {}", errs.join("; ")) }
    }

    /// Decode and upload every media frame `graph` needs; returns the lookup for this frame.
    fn prepare(&mut self, graph: &FrameGraph) -> Result<HashMap<(MediaId, Time), (MediaId, u64)>> {
        let mut index = HashMap::new();
        for n in needs(graph) {
            let key = (n.media, n.scope);
            let vf = self.decoders.decode(n.media, n.scope, n.time)?;
            index.insert((n.media, n.time), key);
            if self.uploaded.get(&key).map(|u| u.pts == vf.pts).unwrap_or(false) {
                continue;
            }
            let t0 = Instant::now();
            let owned;
            let cpu = match cpu_frame(&vf) {
                Some(c) => c,
                None => {
                    let (w, h) = vf.display_size();
                    owned = self.rgba.convert(&vf, w, h).map_err(|e| anyhow!("converting a frame of media {}: {e:#}", n.media))?;
                    CpuFrame::rgba(w, h, owned.as_raw())
                }
            };
            let (w, h) = cpu.display_size();
            let format = Uploader::target_format(&cpu);
            let reuse = self.uploaded.remove(&key).filter(|u| u.frame.width == w && u.frame.height == h && u.frame.texture.format() == format);
            let frame = match reuse {
                Some(u) => u.frame,
                None => self.renderer.media_frame(w, h, format),
            };
            self.uploader.upload_into(&self.gpu, &cpu, &frame)?;
            self.uploaded.insert(key, Uploaded { pts: vf.pts, frame });
            self.stats.uploads += 1;
            self.stats.upload_s += t0.elapsed().as_secs_f64();
        }
        Ok(index)
    }

    /// Composite the sequence at `time` into a pooled frame (hand it back with `recycle`).
    pub fn composite(&mut self, time: Time, width: u32, height: u32) -> Result<Frame> {
        let graph = resolve_frame(&self.project, self.sequence, time).ok_or_else(|| anyhow!("sequence {} didn't resolve at {time}", self.sequence))?;
        self.decoders.begin_frame();
        let prepared = self.prepare(&graph);
        for k in self.decoders.end_frame() {
            if let Some(u) = self.uploaded.remove(&k) {
                self.renderer.recycle(u.frame);
            }
        }
        let index = prepared?;
        self.stats.decode_s = self.decoders.decode_s;
        self.stats.decoders_opened = self.decoders.opened;
        let t0 = Instant::now();
        let sources = Sources { uploaded: &self.uploaded, index };
        let scale = height as f32 / graph.height.max(1) as f32;
        let out = self.renderer.render(&graph, &sources, width, height, scale)?;
        self.stats.composite_s += t0.elapsed().as_secs_f64();
        self.stats.frames += 1;
        Ok(out)
    }

    /// Straight-alpha RGBA8 of the sequence at `time`, tightly packed.
    pub fn draw_rgba8(&mut self, time: Time, width: u32, height: u32) -> Result<Vec<u8>> {
        let out = self.composite(time, width, height)?;
        let t0 = Instant::now();
        let rgba = self.renderer.read_rgba8(&out);
        self.renderer.recycle(out);
        self.stats.readback_s += t0.elapsed().as_secs_f64();
        let rgba = rgba?;
        self.check_gpu()?;
        Ok(rgba)
    }
}

fn color_matrix(m: Matrix) -> ColorMatrix {
    match m {
        Matrix::Bt601 => ColorMatrix::Bt601,
        Matrix::Bt709 => ColorMatrix::Bt709,
        Matrix::Bt2020 => ColorMatrix::Bt2020,
    }
}

impl FrameRenderer for GpuFrameRenderer {
    fn supports(&self, layout: PixelLayout) -> bool {
        matches!(layout, PixelLayout::Rgba8 | PixelLayout::Nv12)
    }

    fn render(&mut self, time: Time, target: &mut FrameTarget<'_>) -> Result<()> {
        let t0 = Instant::now();
        let (w, h) = (target.width, target.height);
        let row = w as usize * target.layout.bytes_per_pixel();
        match target.layout {
            PixelLayout::Rgba8 => {
                let rgba = self.draw_rgba8(time, w, h)?;
                for y in 0..h as usize {
                    target.row_mut(y as u32).copy_from_slice(&rgba[y * row..(y + 1) * row]);
                }
            }
            PixelLayout::Nv12 => {
                let out = self.composite(time, w, h)?;
                let t1 = Instant::now();
                let full = target.color.range == Range::Full;
                let nv12 = self.renderer.read_nv12(&out, color_matrix(target.color.matrix), full);
                self.renderer.recycle(out);
                let nv12 = nv12?;
                self.check_gpu()?;
                let (wu, hu) = (w as usize, h as usize);
                if nv12.len() < wu * hu + wu * (hu / 2) {
                    bail!("NV12 readback is {} bytes, expected {}", nv12.len(), wu * hu * 3 / 2);
                }
                for y in 0..hu {
                    target.row_mut(y as u32).copy_from_slice(&nv12[y * wu..(y + 1) * wu]);
                }
                let uv = &nv12[wu * hu..];
                for y in 0..hu / 2 {
                    target.uv_row_mut(y as u32).copy_from_slice(&uv[y * wu..(y + 1) * wu]);
                }
                self.stats.readback_s += t1.elapsed().as_secs_f64();
            }
            PixelLayout::Rgba16 => bail!("the GPU renderer doesn't write 16-bit RGBA yet"),
        }
        self.render_s += t0.elapsed().as_secs_f64();
        Ok(())
    }
}
