//! CPU frame to GPU frame: planes go up as integer textures (one cached set per format and
//! size, so steady playback allocates nothing), then one pass converts them to an upright,
//! premultiplied `FRAME_FORMAT` frame.
//!
//! Color: the same pass brings the clip into Razor's working space (Rec.709, gamma 2.4, SDR)
//! with razor-colorspace's WGSL snippet, straight after Y'CbCr to R'G'B' (and before
//! premultiplying, for RGBA), before anything else touches the pixel. The `ConversionParams`
//! come from the file being decoded: `ClipColors::params` gives `conversion_for_media` for
//! originals (the probed tags, the clip's HDR override and the sequence's settings, cached per
//! clip and project revision) and `ConversionParams::identity()` for proxies, which
//! razor-analysis already converted to Rec.709 with the same math, so a proxy is never tone
//! mapped twice. Identity conversions run a pipeline with no color code in it at all.

use crate::frame::{CpuFrame, PixelFormat, Transfer};
use crate::gfx::{self, BindCache, Slot, UniformRing};
use razor_colorspace::{ColorSpace, ConversionParams};
use razor_core::{MediaId, Project, SequenceId};
use razor_gpu::{wgpu, Frame, Gpu, FRAME_FORMAT};
use std::collections::HashMap;

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct ConvU {
    size: [f32; 4],
    chroma: [f32; 4],
    mode: [u32; 4],
    mode2: [u32; 4],
    /// WGSL `color: RazorColor`.
    color: ConversionParams,
}

// The WGSL struct has `color` at byte 64 and every member on a 16-byte boundary.
const _: () = assert!(std::mem::offset_of!(ConvU, color) == 64);
const _: () = assert!(std::mem::size_of::<ConvU>() == 64 + 288 && std::mem::size_of::<ConvU>() % 16 == 0);

struct PlaneSet {
    tex: Vec<(wgpu::Texture, wgpu::TextureView)>,
}

pub struct Uploader {
    /// Converting pipelines for `FRAME_FORMAT` and `Rgba8Unorm` targets.
    pipeline: wgpu::RenderPipeline,
    pipeline8: wgpu::RenderPipeline,
    /// The same decode without the conversion, for identity conversions.
    plain: wgpu::RenderPipeline,
    plain8: wgpu::RenderPipeline,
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

/// The convert shader: razor-colorspace's snippet, then `shaders/convert.wgsl`.
pub fn convert_wgsl() -> String {
    format!("{}\n{}", razor_colorspace::wgsl::SNIPPET, include_str!("shaders/convert.wgsl"))
}

impl Uploader {
    pub fn new(gpu: &Gpu) -> Uploader {
        let ubo_layout = gfx::ubo_layout(gpu);
        let tex_layout = gfx::texture_layout(gpu, &[Slot::Uint, Slot::Uint, Slot::Uint], "razor upload planes");
        let module = gfx::shader(gpu, "razor convert", &convert_wgsl());
        let mk = |fs, format| {
            gfx::pipeline(gpu, gfx::PipeDesc { label: "razor convert", module: &module, vs: "vs", fs, layouts: &[&ubo_layout, &tex_layout], format, blend: None, strip: false })
        };
        let pipeline = mk("fs", FRAME_FORMAT);
        let pipeline8 = mk("fs", wgpu::TextureFormat::Rgba8Unorm);
        let plain = mk("fs_plain", FRAME_FORMAT);
        let plain8 = mk("fs_plain", wgpu::TextureFormat::Rgba8Unorm);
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
        Uploader { pipeline, pipeline8, plain, plain8, ubo_layout, tex_layout, ring, planes: HashMap::new(), dummy, binds: BindCache::new(gpu) }
    }

    /// The conversion `upload` and `upload_into` use when the caller doesn't pass one, from the
    /// frame's own tags: HLG and PQ are taken as BT.2100 (BT.2020 primaries) and tone mapped
    /// with Razor's defaults, everything else passes through. The engine knows more (primaries,
    /// the clip's override, the sequence's settings, proxy or not) and passes
    /// `ClipColors::params` to `upload_into_with` instead.
    pub fn default_conversion(f: &CpuFrame) -> ConversionParams {
        let source = match f.transfer {
            Transfer::Sdr => return ConversionParams::identity(),
            Transfer::Hlg => ColorSpace::BT2100_HLG,
            Transfer::Pq => ColorSpace::BT2100_PQ,
        };
        razor_colorspace::conversion_for(&ColorSpace { full_range: f.full_range, ..source }, &ColorSpace::REC709)
    }

    /// Texture format an uploaded frame should use: `Rgba8Unorm` for 8-bit SDR sources (same
    /// values, half the memory and bandwidth; on the R7 that's most of a preview frame's cost),
    /// `FRAME_FORMAT` for 10-bit and HDR sources so grading keeps their precision. The
    /// compositor samples either.
    pub fn target_format(f: &CpuFrame) -> wgpu::TextureFormat {
        if f.format.bits() > 8 || f.transfer != Transfer::Sdr { FRAME_FORMAT } else { wgpu::TextureFormat::Rgba8Unorm }
    }

    /// Upload into a new frame of the upright size, in `target_format`, with
    /// `default_conversion`.
    pub fn upload(&mut self, gpu: &Gpu, f: &CpuFrame) -> anyhow::Result<Frame> {
        self.upload_with(gpu, f, &Self::default_conversion(f))
    }

    /// `target_format` for a frame uploaded with `color`: any real conversion gets
    /// `FRAME_FORMAT` (converted 8-bit sources are no longer 8-bit values).
    pub fn target_format_with(f: &CpuFrame, color: &ConversionParams) -> wgpu::TextureFormat {
        if color.is_identity() { Self::target_format(f) } else { FRAME_FORMAT }
    }

    /// `upload` with the clip's conversion, in `target_format_with`.
    pub fn upload_with(&mut self, gpu: &Gpu, f: &CpuFrame, color: &ConversionParams) -> anyhow::Result<Frame> {
        let (w, h) = f.display_size();
        let out = Frame::with_format(gpu, w, h, "uploaded frame", Self::target_format_with(f, color), razor_gpu::FRAME_USAGE_RENDER);
        self.upload_into_with(gpu, f, &out, color)?;
        Ok(out)
    }

    /// Upload into an existing frame (`Renderer::media_frame` hands out the right kind from a
    /// pool: `target_format`, no `STORAGE_BINDING`). `out` must be the upright size and
    /// `FRAME_FORMAT` or `Rgba8Unorm`. Submits its own small command buffer, so the planes can
    /// be reused by the next call right away. Uses `default_conversion`.
    pub fn upload_into(&mut self, gpu: &Gpu, f: &CpuFrame, out: &Frame) -> anyhow::Result<()> {
        self.upload_into_with(gpu, f, out, &Self::default_conversion(f))
    }

    /// `upload_into` with the clip's conversion (`ClipColors::params`).
    pub fn upload_into_with(&mut self, gpu: &Gpu, f: &CpuFrame, out: &Frame, color: &ConversionParams) -> anyhow::Result<()> {
        f.validate()?;
        let (dw, dh) = f.display_size();
        anyhow::ensure!(out.width == dw && out.height == dh, "upload target is {}x{}, frame is {}x{}", out.width, out.height, dw, dh);
        let identity = color.is_identity();
        let pipeline = match (out.texture.format(), identity) {
            (FRAME_FORMAT, false) => &self.pipeline,
            (FRAME_FORMAT, true) => &self.plain,
            (wgpu::TextureFormat::Rgba8Unorm, false) => &self.pipeline8,
            (wgpu::TextureFormat::Rgba8Unorm, true) => &self.plain8,
            (other, _) => anyhow::bail!("can't upload into a {other:?} frame"),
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
            mode2: [f.full_range as u32, 0, (f.format == PixelFormat::Bgra) as u32, 0],
            color: *color,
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

/// Each clip's `ConversionParams`, worked out once per clip and project revision (the probed
/// tags, the clip's `HdrMode` override and the sequence's color settings only change through
/// ops, and every op bumps `Project::revision`). One per open project: call `clear` when
/// another project opens.
#[derive(Default)]
pub struct ClipColors {
    revision: u64,
    params: HashMap<(SequenceId, MediaId), ConversionParams>,
}

impl ClipColors {
    pub fn new() -> ClipColors {
        ClipColors::default()
    }

    /// The conversion for a frame of `media` shown in `seq`. `from_proxy` frames get the
    /// identity: proxies are already Rec.709 (razor-analysis bakes this same conversion in
    /// with a 3D LUT), so they are never tone mapped twice.
    pub fn params(&mut self, project: &Project, seq: SequenceId, media: MediaId, from_proxy: bool) -> ConversionParams {
        if from_proxy {
            return ConversionParams::identity();
        }
        if project.revision != self.revision {
            self.params.clear();
            self.revision = project.revision;
        }
        *self.params.entry((seq, media)).or_insert_with(|| razor_colorspace::conversion_for_media(project, seq, media))
    }

    pub fn clear(&mut self) {
        self.params.clear();
    }
}
