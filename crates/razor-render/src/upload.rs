//! CPU frame to GPU frame: planes go up as integer textures (one cached set per format and
//! size, so steady playback allocates nothing), then one pass converts them to an upright,
//! premultiplied `FRAME_FORMAT` frame.

use crate::frame::{CpuFrame, PixelFormat, Transfer};
use crate::gfx::{self, BindCache, Slot, UniformRing};
use razor_gpu::{wgpu, Frame, Gpu, FRAME_FORMAT};
use std::collections::HashMap;

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct ConvU {
    size: [f32; 4],
    chroma: [f32; 4],
    mode: [u32; 4],
    mode2: [u32; 4],
}

struct PlaneSet {
    tex: Vec<(wgpu::Texture, wgpu::TextureView)>,
}

pub struct Uploader {
    pipeline: wgpu::RenderPipeline,
    pipeline8: wgpu::RenderPipeline,
    ubo_layout: wgpu::BindGroupLayout,
    tex_layout: wgpu::BindGroupLayout,
    ring: UniformRing,
    planes: HashMap<(PixelFormat, u32, u32), PlaneSet>,
    dummy: wgpu::TextureView,
    binds: BindCache,
}

fn plane_format(f: PixelFormat, i: usize) -> wgpu::TextureFormat {
    use wgpu::TextureFormat as T;
    match (f, i) {
        (PixelFormat::Rgba | PixelFormat::Bgra, _) => T::Rgba8Uint,
        (PixelFormat::Nv12, 1) => T::Rg8Uint,
        (PixelFormat::P010, 1) => T::Rg16Uint,
        (PixelFormat::P010 | PixelFormat::Yuv420p10 | PixelFormat::Yuv422p10 | PixelFormat::Yuv444p10, _) => T::R16Uint,
        _ => T::R8Uint,
    }
}

/// The built-in HDR tone map (HLG/PQ BT.2020 to SDR Rec.709). See `Uploader::with_tone_map`.
pub const DEFAULT_TONE_MAP_WGSL: &str = include_str!("shaders/tonemap.wgsl");

impl Uploader {
    pub fn new(gpu: &Gpu) -> Uploader {
        Self::with_tone_map(gpu, DEFAULT_TONE_MAP_WGSL)
    }

    /// HDR hook. `tone_map_wgsl` replaces the built-in tone map and must define
    /// `fn hdr_to_sdr(rgb: vec3<f32>, transfer: u32) -> vec3<f32>`: `rgb` is non-linear BT.2020
    /// R'G'B' straight after YUV to RGB (0..1), `transfer` is 1 for HLG and 2 for PQ, and the
    /// result is display-referred Rec.709, gamma-encoded, 0..1 (the frame convention). It runs
    /// only for frames whose `CpuFrame::transfer` isn't `Sdr`, before rotation is written out
    /// and before any compositing. razor-colorspace plugs in here.
    pub fn with_tone_map(gpu: &Gpu, tone_map_wgsl: &str) -> Uploader {
        let ubo_layout = gfx::ubo_layout(gpu);
        let tex_layout = gfx::texture_layout(gpu, &[Slot::Uint, Slot::Uint, Slot::Uint], "razor upload planes");
        let src = format!("{}\n{}", include_str!("shaders/convert.wgsl"), tone_map_wgsl);
        let module = gfx::shader(gpu, "razor convert", &src);
        let mk = |format| {
            gfx::pipeline(gpu, gfx::PipeDesc { label: "razor convert", module: &module, vs: "vs", fs: "fs", layouts: &[&ubo_layout, &tex_layout], format, blend: None, strip: false })
        };
        let pipeline = mk(FRAME_FORMAT);
        let pipeline8 = mk(wgpu::TextureFormat::Rgba8Unorm);
        let ring = UniformRing::new(gpu, &ubo_layout);
        let dummy_tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("razor dummy plane"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let dummy = dummy_tex.create_view(&Default::default());
        Uploader { pipeline, pipeline8, ubo_layout, tex_layout, ring, planes: HashMap::new(), dummy, binds: BindCache::new(gpu) }
    }

    /// Texture format an uploaded frame should use: `Rgba8Unorm` for 8-bit SDR sources (same
    /// values, half the memory and bandwidth; on the R7 that's most of a preview frame's cost),
    /// `FRAME_FORMAT` for 10-bit and HDR sources so grading keeps their precision. The
    /// compositor samples either.
    pub fn target_format(f: &CpuFrame) -> wgpu::TextureFormat {
        if f.format.bits() > 8 || f.transfer != Transfer::Sdr { FRAME_FORMAT } else { wgpu::TextureFormat::Rgba8Unorm }
    }

    /// Upload into a new frame of the upright size, in `target_format`.
    pub fn upload(&mut self, gpu: &Gpu, f: &CpuFrame) -> anyhow::Result<Frame> {
        let (w, h) = f.display_size();
        let out = Frame::with_format(gpu, w, h, "uploaded frame", Self::target_format(f), razor_gpu::FRAME_USAGE_RENDER);
        self.upload_into(gpu, f, &out)?;
        Ok(out)
    }

    /// Upload into an existing frame (`Renderer::media_frame` hands out the right kind from a
    /// pool: `target_format`, no `STORAGE_BINDING`). `out` must be the upright size and
    /// `FRAME_FORMAT` or `Rgba8Unorm`. Submits its own small command buffer, so the planes can
    /// be reused by the next call right away.
    pub fn upload_into(&mut self, gpu: &Gpu, f: &CpuFrame, out: &Frame) -> anyhow::Result<()> {
        f.validate()?;
        let (dw, dh) = f.display_size();
        anyhow::ensure!(out.width == dw && out.height == dh, "upload target is {}x{}, frame is {}x{}", out.width, out.height, dw, dh);
        let pipeline = match out.texture.format() {
            FRAME_FORMAT => &self.pipeline,
            wgpu::TextureFormat::Rgba8Unorm => &self.pipeline8,
            other => anyhow::bail!("can't upload into a {other:?} frame"),
        };
        let key = (f.format, f.width, f.height);
        if !self.planes.contains_key(&key) {
            // Formats and sizes change rarely (a new clip); keep a handful.
            if self.planes.len() >= 8 {
                self.planes.clear();
            }
            let tex = (0..f.format.planes())
                .map(|i| {
                    let (pw, ph) = f.format.plane_size(i, f.width, f.height);
                    let t = gpu.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("razor upload plane"),
                        size: wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: plane_format(f.format, i),
                        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    });
                    let v = t.create_view(&Default::default());
                    (t, v)
                })
                .collect();
            self.planes.insert(key, PlaneSet { tex });
        }
        let set = &self.planes[&key];
        for (i, (t, _)) in set.tex.iter().enumerate() {
            let (pw, ph) = f.format.plane_size(i, f.width, f.height);
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: t, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                f.planes[i],
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(f.strides[i] as u32), rows_per_image: Some(ph) },
                wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 },
            );
        }
        let (kr, kb) = f.matrix.coeffs();
        let (cdx, cdy) = f.format.chroma_div();
        let layout = match f.format {
            PixelFormat::Nv12 | PixelFormat::P010 => 1,
            PixelFormat::Rgba | PixelFormat::Bgra => 2,
            PixelFormat::Gray => 3,
            _ => 0,
        };
        let u = ConvU {
            size: [dw as f32, dh as f32, f.width as f32, f.height as f32],
            chroma: [cdx as f32, cdy as f32, kr, kb],
            mode: [f.rotation.quarter_turns(), layout, f.format.bits(), if f.format == PixelFormat::P010 { 6 } else { 0 }],
            mode2: [
                f.full_range as u32,
                match f.transfer {
                    Transfer::Sdr => 0,
                    Transfer::Hlg => 1,
                    Transfer::Pq => 2,
                },
                (f.format == PixelFormat::Bgra) as u32,
                0,
            ],
        };
        self.ring.reset();
        let off = self.ring.push(&u);
        self.ring.flush(gpu);
        let pv = |i: usize| set.tex.get(i).map(|(_, v)| v).unwrap_or(&self.dummy);
        let views = [pv(0), pv(1), pv(2)];
        let bg = self.binds.get(gpu, 0, &self.tex_layout, &views);
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("razor upload") });
        {
            let mut rp = gfx::begin(&mut enc, &out.view, None);
            rp.set_pipeline(pipeline);
            rp.set_bind_group(0, &self.ring.bind, &[off]);
            rp.set_bind_group(1, &bg, &[]);
            rp.draw(0..3, 0..1);
        }
        gpu.queue.submit(Some(enc.finish()));
        self.binds.end_frame();
        let _ = &self.ubo_layout;
        Ok(())
    }
}
