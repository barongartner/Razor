//! Moving frames between the CPU and the GPU: used by stats, scopes readback, tests and the
//! Ask AI `look` path. Readbacks block on the GPU, so call them off the UI thread.

use crate::math::{f16_bits, f16_to_f32};
use razor_gpu::{Frame, Gpu, wgpu};

/// Uploads straight-alpha RGBA (display values, 0..1) as a premultiplied frame.
pub fn upload(gpu: &Gpu, width: u32, height: u32, rgba: &[[f32; 4]]) -> Frame {
    assert_eq!(rgba.len(), (width * height) as usize);
    let frame = Frame::new(gpu, width, height, "razor-color upload");
    let data: Vec<u16> = rgba.iter().flat_map(|p| [p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]].map(f16_bits)).collect();
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: &frame.texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        bytemuck::cast_slice(&data),
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 8), rows_per_image: Some(height) },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
    frame
}

/// Uploads 8-bit RGBA (sRGB display values, straight alpha).
pub fn upload_rgba8(gpu: &Gpu, width: u32, height: u32, rgba: &[u8]) -> Frame {
    let px: Vec<[f32; 4]> = rgba.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]].map(|v| v as f32 / 255.0)).collect();
    upload(gpu, width, height, &px)
}

/// Copies a texture into a mappable buffer and waits for it. Returns tightly packed rows.
pub fn read_texture(gpu: &Gpu, texture: &wgpu::Texture, width: u32, height: u32, bytes_per_pixel: u32) -> Vec<u8> {
    let row = width * bytes_per_pixel;
    let padded = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("razor-color readback"),
        size: (padded * height) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("razor-color readback") });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(height) },
        },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([enc.finish()]);
    let bytes = map_read(gpu, &buf);
    let mut out = Vec::with_capacity((row * height) as usize);
    for y in 0..height as usize {
        let start = y * padded as usize;
        out.extend_from_slice(&bytes[start..start + row as usize]);
    }
    out
}

/// Maps a MAP_READ buffer (after its copy was submitted) and returns its bytes.
pub(crate) fn map_read(gpu: &Gpu, buf: &wgpu::Buffer) -> Vec<u8> {
    let slice = buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().expect("map callback").expect("map buffer");
    let v = slice.get_mapped_range().expect("mapped range").to_vec();
    buf.unmap();
    v
}

/// Reads a frame back as straight-alpha f32 RGBA (display values).
pub fn read_frame(gpu: &Gpu, frame: &Frame) -> Vec<[f32; 4]> {
    let bytes = read_texture(gpu, &frame.texture, frame.width, frame.height, 8);
    bytes
        .chunks_exact(8)
        .map(|h| {
            let f = |i: usize| f16_to_f32(u16::from_le_bytes([h[i], h[i + 1]]));
            let p = [f(0), f(2), f(4), f(6)];
            if p[3] > 0.0 && p[3] < 1.0 { [p[0] / p[3], p[1] / p[3], p[2] / p[3], p[3]] } else { p }
        })
        .collect()
}

/// Reads a frame back as 8-bit RGBA, clamped and rounded (for PNGs and the AI `look` tool).
pub fn read_frame_rgba8(gpu: &Gpu, frame: &Frame) -> Vec<u8> {
    read_frame(gpu, frame).iter().flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)).collect()
}
