//! Frames back to the CPU: straight-alpha RGBA8 (thumbnails, the Ask AI look tool, export
//! checks, PNG stills) or NV12 converted on the GPU (export: x264 takes NV12 directly, so the
//! CPU does no color conversion and reads 1.5 bytes per pixel instead of 4).

use crate::builtin::Builtin;
use crate::frame::ColorMatrix;
use razor_gpu::{wgpu, Frame, Gpu, TexturePool};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

/// One plane inside the readback buffer.
#[derive(Copy, Clone, Debug)]
struct Region {
    offset: u64,
    bpr: u32,
    row: u32,
    rows: u32,
}

/// A readback in flight. Poll with `try_take` from a UI loop, or `wait` on a worker thread.
pub struct PendingRead {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    width: u32,
    height: u32,
    regions: [Option<Region>; 2],
}

const PENDING: u8 = 0;
const READY: u8 = 1;
const FAILED: u8 = 2;

fn align(v: u32) -> u32 {
    v.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT
}

fn texture(gpu: &Gpu, w: u32, h: u32, format: wgpu::TextureFormat) -> (wgpu::Texture, wgpu::TextureView) {
    let t = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("razor readback"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let v = t.create_view(&Default::default());
    (t, v)
}

/// Draw `frame` through `pipe` into a new texture and copy it into `buffer` at `offset`.
#[allow(clippy::too_many_arguments)]
fn pass(gpu: &Gpu, b: &Builtin, enc: &mut wgpu::CommandEncoder, ubo: &wgpu::BindGroup, frame: &Frame, pipe: &wgpu::RenderPipeline, format: wgpu::TextureFormat, size: (u32, u32), buffer: &wgpu::Buffer, r: Region) {
    let (t, v) = texture(gpu, size.0, size.1, format);
    let tex = b.tex_group(gpu, &frame.view, b.dummy_view());
    {
        let mut rp = crate::gfx::begin(enc, &v, Some(wgpu::Color::TRANSPARENT));
        rp.set_pipeline(pipe);
        rp.set_bind_group(0, ubo, &[]);
        rp.set_bind_group(1, &tex, &[]);
        rp.draw(0..3, 0..1);
    }
    enc.copy_texture_to_buffer(
        t.as_image_copy(),
        wgpu::TexelCopyBufferInfo { buffer, layout: wgpu::TexelCopyBufferLayout { offset: r.offset, bytes_per_row: Some(r.bpr), rows_per_image: Some(size.1) } },
        wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
    );
}

fn finish(gpu: &Gpu, enc: wgpu::CommandEncoder, buffer: wgpu::Buffer, w: u32, h: u32, regions: [Option<Region>; 2]) -> PendingRead {
    gpu.queue.submit(Some(enc.finish()));
    let state = Arc::new(AtomicU8::new(PENDING));
    let s2 = state.clone();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| s2.store(if r.is_ok() { READY } else { FAILED }, Ordering::Release));
    PendingRead { buffer, state, width: w, height: h, regions }
}

pub(crate) fn begin(gpu: &Gpu, b: &Builtin, pool: &mut TexturePool, frame: &Frame) -> PendingRead {
    let (w, h) = (frame.width, frame.height);
    let r = Region { offset: 0, bpr: align(w * 4), row: w * 4, rows: h };
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("razor readback"),
        size: r.bpr as u64 * h as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let ubo = b.ubo_group(gpu, &pool.uniform(gpu, &[0u8; 16]));
    let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("razor readback") });
    pass(gpu, b, &mut enc, &ubo, frame, &b.readback, wgpu::TextureFormat::Rgba8Unorm, (w, h), &buffer, r);
    finish(gpu, enc, buffer, w, h, [Some(r), None])
}

/// NV12: the Y plane (w x h bytes) followed by interleaved UV (w x h/2 bytes). Needs even sizes.
pub(crate) fn begin_nv12(gpu: &Gpu, b: &Builtin, pool: &mut TexturePool, frame: &Frame, matrix: ColorMatrix, full_range: bool) -> anyhow::Result<PendingRead> {
    let (w, h) = (frame.width, frame.height);
    anyhow::ensure!(w % 2 == 0 && h % 2 == 0, "NV12 needs even sizes, got {w}x{h}");
    let ry = Region { offset: 0, bpr: align(w), row: w, rows: h };
    let ruv = Region { offset: ry.bpr as u64 * h as u64, bpr: align(w), row: w, rows: h / 2 };
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("razor readback nv12"),
        size: ruv.offset + ruv.bpr as u64 * (h / 2) as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let (kr, kb) = matrix.coeffs();
    let u = [kr, kb, full_range as u32 as f32, 0.0];
    let ubo = b.ubo_group(gpu, &pool.uniform(gpu, bytemuck::cast_slice(&u)));
    let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("razor readback nv12") });
    pass(gpu, b, &mut enc, &ubo, frame, &b.luma, wgpu::TextureFormat::R8Unorm, (w, h), &buffer, ry);
    pass(gpu, b, &mut enc, &ubo, frame, &b.chroma, wgpu::TextureFormat::Rg8Unorm, (w / 2, h / 2), &buffer, ruv);
    Ok(finish(gpu, enc, buffer, w, h, [Some(ry), Some(ruv)]))
}

impl PendingRead {
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn take(&self) -> anyhow::Result<Vec<u8>> {
        anyhow::ensure!(self.state.load(Ordering::Acquire) == READY, "readback failed");
        let total: usize = self.regions.iter().flatten().map(|r| r.row as usize * r.rows as usize).sum();
        let mut out = Vec::with_capacity(total);
        {
            let view = self.buffer.slice(..).get_mapped_range().map_err(|e| anyhow::anyhow!("readback map: {e:?}"))?;
            for r in self.regions.iter().flatten() {
                for y in 0..r.rows as usize {
                    let s = r.offset as usize + y * r.bpr as usize;
                    out.extend_from_slice(&view[s..s + r.row as usize]);
                }
            }
        }
        self.buffer.unmap();
        Ok(out)
    }

    /// The pixels if the GPU is done, without blocking.
    pub fn try_take(&self, gpu: &Gpu) -> Option<anyhow::Result<Vec<u8>>> {
        let _ = gpu.device.poll(wgpu::PollType::Poll);
        match self.state.load(Ordering::Acquire) {
            PENDING => None,
            _ => Some(self.take()),
        }
    }

    /// Block until the pixels are back. Not on the UI thread.
    pub fn wait(self, gpu: &Gpu) -> anyhow::Result<Vec<u8>> {
        while self.state.load(Ordering::Acquire) == PENDING {
            let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        }
        self.take()
    }
}

/// Write straight-alpha RGBA8 pixels as a PNG.
pub fn save_png(path: impl AsRef<std::path::Path>, width: u32, height: u32, rgba: &[u8]) -> anyhow::Result<()> {
    if let Some(dir) = path.as_ref().parent() {
        std::fs::create_dir_all(dir)?;
    }
    image::save_buffer(path.as_ref(), rgba, width, height, image::ExtendedColorType::Rgba8)?;
    Ok(())
}
