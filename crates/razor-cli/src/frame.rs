//! Frame textures, reading them back to the CPU, and PNG output.
//!
//! Frames follow razor-gpu's convention: Rgba16Float, premultiplied alpha, display-referred
//! sRGB gamma values. Readback undoes the premultiply and rounds to 8-bit straight alpha,
//! which is what PNG wants.

use crate::error::{CliError, CliResult};
use crate::gpu::GpuCtx;
use std::path::Path;

/// Must match `razor_gpu::FRAME_FORMAT` (frames move between the two after merge).
pub const FRAME_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const BYTES_PER_PIXEL: u32 = 8;

pub struct FrameTex {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
}

impl FrameTex {
    pub fn new(gpu: &GpuCtx, width: u32, height: u32, label: &str) -> FrameTex {
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FRAME_FORMAT,
            usage: gpu.frame_usage,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        FrameTex { texture, view, width, height }
    }
}

/// Row pitch for a texture-to-buffer copy (rows are padded to 256 bytes).
pub fn padded_row(width: u32, bytes_per_pixel: u32) -> u32 {
    let a = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    (width * bytes_per_pixel).div_ceil(a) * a
}

/// Half float to f32, exact for every input (subnormals, infinities and NaN included).
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h >> 15) as u32) << 31;
    let exp = ((h >> 10) & 0x1f) as u32;
    let man = (h & 0x3ff) as u32;
    let bits = if exp == 0 {
        if man == 0 {
            sign
        } else {
            let mut e: u32 = 127 - 15 + 1;
            let mut m = man;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | (e << 23) | ((m & 0x3ff) << 13)
        }
    } else if exp == 31 {
        sign | 0x7f80_0000 | (man << 13)
    } else {
        sign | ((exp + 127 - 15) << 23) | (man << 13)
    };
    f32::from_bits(bits)
}

fn to_u8(v: f32) -> u8 {
    // NaN clamps to NaN, and NaN as u8 is 0.
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// One row of premultiplied Rgba16Float (little-endian) to straight-alpha RGBA8.
pub fn convert_row(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src.chunks_exact(8).zip(dst.chunks_exact_mut(4)) {
        let c = |i: usize| f16_to_f32(u16::from_le_bytes([s[i], s[i + 1]]));
        let a = c(6).clamp(0.0, 1.0);
        let (mut r, mut g, mut b) = (c(0), c(2), c(4));
        if a <= 0.0 {
            (r, g, b) = (0.0, 0.0, 0.0);
        } else if a < 1.0 {
            (r, g, b) = (r / a, g / a, b / a);
        }
        d[0] = to_u8(r);
        d[1] = to_u8(g);
        d[2] = to_u8(b);
        d[3] = to_u8(a);
    }
}

/// A mappable buffer sized for one frame plus the RGBA8 result, both reused across reads.
pub struct Readback {
    buffer: wgpu::Buffer,
    row: u32,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    /// Set by the map callback: None while pending, then the result.
    mapped: std::sync::Arc<std::sync::Mutex<Option<Result<(), String>>>>,
}

impl Readback {
    pub fn new(gpu: &GpuCtx, width: u32, height: u32) -> Readback {
        let row = padded_row(width, BYTES_PER_PIXEL);
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: row as u64 * height as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Readback { buffer, row, width, height, rgba: vec![0; width as usize * height as usize * 4], mapped: Default::default() }
    }

    /// Copy `frame` back and return it as straight-alpha RGBA8, rows top to bottom. Blocks
    /// until the GPU has finished everything submitted before it.
    pub fn read(&mut self, gpu: &GpuCtx, frame: &FrameTex) -> CliResult<&[u8]> {
        if (frame.width, frame.height) != (self.width, self.height) {
            return Err(CliError::Internal(format!(
                "readback is {}x{}, frame is {}x{}",
                self.width, self.height, frame.width, frame.height
            )));
        }
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("readback") });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &frame.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(self.row), rows_per_image: Some(self.height) },
            },
            wgpu::Extent3d { width: self.width, height: self.height, depth_or_array_layers: 1 },
        );
        gpu.queue.submit([enc.finish()]);
        *self.mapped.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let slot = self.mapped.clone();
        self.buffer.map_async(wgpu::MapMode::Read, .., move |r| {
            *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(r.map_err(|e| e.to_string()));
        });
        gpu.wait()?;
        match self.mapped.lock().unwrap_or_else(|p| p.into_inner()).take() {
            Some(Ok(())) => {}
            Some(Err(e)) => return Err(CliError::Gpu(format!("mapping the readback buffer: {e}"))),
            None => return Err(CliError::Gpu("readback map callback never ran".into())),
        }
        {
            let data = self.buffer.get_mapped_range(..).map_err(|e| CliError::Gpu(format!("readback view: {e}")))?;
            let src_row = self.row as usize;
            let dst_row = self.width as usize * 4;
            for y in 0..self.height as usize {
                let s = &data[y * src_row..y * src_row + self.width as usize * BYTES_PER_PIXEL as usize];
                convert_row(s, &mut self.rgba[y * dst_row..(y + 1) * dst_row]);
            }
        }
        self.buffer.unmap();
        Ok(&self.rgba)
    }
}

/// Write RGBA8 rows as a PNG, making the parent folder if needed.
pub fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> CliResult<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| CliError::io(dir.display(), e))?;
    }
    let f = std::fs::File::create(path).map_err(|e| CliError::io(path.display(), e))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), width, height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let png_err = |e: png::EncodingError| CliError::Io(format!("{}: {e}", path.display()));
    let mut w = enc.write_header().map_err(png_err)?;
    w.write_image_data(rgba).map_err(png_err)?;
    w.finish().map_err(png_err)
}

/// Pixel at (x, y) from an RGBA8 buffer.
pub fn pixel(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = (y as usize * width as usize + x as usize) * 4;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats() {
        assert_eq!(f16_to_f32(0x0000), 0.0);
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0x3800), 0.5);
        assert_eq!(f16_to_f32(0xc000), -2.0);
        assert_eq!(f16_to_f32(0x7bff), 65504.0);
        assert_eq!(f16_to_f32(0x0001), 2f32.powi(-24));
        assert_eq!(f16_to_f32(0x0200), 2f32.powi(-15));
        assert_eq!(f16_to_f32(0x7c00), f32::INFINITY);
        assert!(f16_to_f32(0x7e00).is_nan());
        assert_eq!(f16_to_f32(0x3555), 0.333_251_95);
    }

    fn h(v: f32) -> [u8; 2] {
        // Values used here are exact in f16: 0, 0.25, 0.5, 1.
        let table = [(0.0f32, 0x0000u16), (0.25, 0x3400), (0.5, 0x3800), (1.0, 0x3c00)];
        let bits = table.iter().find(|(f, _)| *f == v).map(|(_, b)| *b).expect("value in table");
        assert_eq!(f16_to_f32(bits), v);
        bits.to_le_bytes()
    }

    #[test]
    fn unpremultiplies_and_rounds() {
        let mut src = Vec::new();
        for px in [[1.0, 0.5, 0.0, 1.0], [0.25, 0.0, 0.25, 0.5], [0.5, 0.5, 0.5, 0.0]] {
            for c in px {
                src.extend_from_slice(&h(c));
            }
        }
        let mut dst = [0u8; 12];
        convert_row(&src, &mut dst);
        assert_eq!(&dst[0..4], &[255, 128, 0, 255]);
        assert_eq!(&dst[4..8], &[128, 0, 128, 128], "0.25 at alpha 0.5 is 0.5 straight");
        assert_eq!(&dst[8..12], &[0, 0, 0, 0], "zero alpha is transparent black");
    }

    #[test]
    fn row_padding() {
        assert_eq!(padded_row(1, 8), 256);
        assert_eq!(padded_row(32, 8), 256);
        assert_eq!(padded_row(33, 8), 512);
        assert_eq!(padded_row(1920, 8), 15360);
    }

    #[test]
    fn png_writes() {
        let dir = std::env::temp_dir().join("razor-cli-test");
        let p = dir.join("t.png");
        write_png(&p, 2, 1, &[255, 0, 0, 255, 0, 0, 255, 128]).unwrap();
        let bytes = std::fs::read(&p).unwrap();
        assert_eq!(&bytes[1..4], b"PNG");
        let _ = std::fs::remove_file(&p);
    }
}
