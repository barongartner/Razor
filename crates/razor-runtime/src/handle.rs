//! `Shared<T>`: the presented-frame handle. The engine needs its output frames to implement
//! `razor_engine::FrameHandle`, which neither razor-engine nor razor-gpu can do for a razor-gpu
//! texture (orphan rule), so frames travel as `Shared<T>` (an `Arc<T>`, cheap to clone) and
//! `T` says how many bytes it pins through `FrameBytes`.
//!
//! - `GpuFrame = Shared<GpuTexture>`: what the GPU compositor (razor-render) makes.
//! - `CpuFrame = Shared<image::RgbaImage>`: what the CPU fallback compositor makes.

use razor_engine::FrameHandle;
use std::ops::Deref;
use std::sync::Arc;

/// Memory a presented frame keeps alive, for the engine's frame-cache budget.
pub trait FrameBytes: Send + Sync + 'static {
    fn frame_bytes(&self) -> usize;
}

/// A presented frame: an `Arc` around the picture.
#[derive(Debug, Default)]
pub struct Shared<T>(pub Arc<T>);

impl<T> Shared<T> {
    pub fn new(v: T) -> Shared<T> {
        Shared(Arc::new(v))
    }
}

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Shared(self.0.clone())
    }
}

impl<T> Deref for Shared<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: FrameBytes> FrameHandle for Shared<T> {
    fn byte_size(&self) -> usize {
        self.0.frame_bytes()
    }
}

impl FrameBytes for image::RgbaImage {
    fn frame_bytes(&self) -> usize {
        self.as_raw().len()
    }
}

#[cfg(feature = "gpu")]
impl FrameBytes for razor_gpu::Frame {
    fn frame_bytes(&self) -> usize {
        let bpp = if self.texture.format() == razor_gpu::wgpu::TextureFormat::Rgba8Unorm { 4 } else { 8 };
        self.width as usize * self.height as usize * bpp
    }
}

/// A frame from the CPU fallback compositor: straight-alpha sRGB RGBA, upright.
pub type CpuFrame = Shared<image::RgbaImage>;
