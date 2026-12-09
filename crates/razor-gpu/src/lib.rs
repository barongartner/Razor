//! Shared GPU plumbing so razor-render, razor-fx and razor-color can be built in parallel.
//!
//! Frame convention (everyone follows it):
//! - Frames are `FRAME_FORMAT` (Rgba16Float) textures, premultiplied alpha.
//! - Values are display-referred Rec.709 / sRGB gamma-encoded, 0..1 (can exceed 1 mid-grade).
//!   Effects that need linear light (blur, glow, exposure) convert in the shader and back.
//! - Every effect is a `VideoPass`: read `input`, write `output`, same size. Masks are applied
//!   by the compositor after the pass (it mixes input and output through the mask), so passes
//!   never deal with masks.
//! - Passes are created once and cache pipelines; per-frame allocation goes through
//!   `TexturePool` so playback never allocates on the hot path.
//!
//! The render agent owns this crate and may extend it. Changes to `VideoPass` or `PassCtx`
//! must stay source-compatible or be coordinated (see CLAUDE.md, "Shared contracts").

use razor_core::{Rate, ResolvedEffect, Time};
use std::sync::Arc;

pub use wgpu;

pub const FRAME_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

pub const FRAME_USAGE: wgpu::TextureUsages = wgpu::TextureUsages::TEXTURE_BINDING
    .union(wgpu::TextureUsages::STORAGE_BINDING)
    .union(wgpu::TextureUsages::RENDER_ATTACHMENT)
    .union(wgpu::TextureUsages::COPY_SRC)
    .union(wgpu::TextureUsages::COPY_DST);

/// Device and queue. Cloned freely (wgpu handles are reference counted).
#[derive(Clone)]
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// Adapter name and backend, for logs and the About box.
    pub adapter_info: Arc<wgpu::AdapterInfo>,
}

/// A frame-sized texture and its default view.
pub struct Frame {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
}

impl Frame {
    pub fn new(gpu: &Gpu, width: u32, height: u32, label: &str) -> Frame {
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FRAME_FORMAT,
            usage: FRAME_USAGE,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Frame { texture, view, width, height }
    }
}

/// Everything a pass gets besides its input and output.
pub struct PassCtx<'a> {
    pub gpu: &'a Gpu,
    pub encoder: &'a mut wgpu::CommandEncoder,
    /// Output size in pixels (preview may be smaller than the sequence).
    pub width: u32,
    pub height: u32,
    /// Preview scale: 1.0 at full sequence resolution, 0.5 at half. Effects sized in pixels
    /// (blur radius) multiply by this so previews match exports.
    pub scale: f32,
    /// Item-local time and sequence frame rate (noise, animated effects).
    pub local: Time,
    pub rate: Rate,
    /// Scratch textures for multi-pass effects.
    pub pool: &'a mut TexturePool,
}

pub trait VideoPass: Send + Sync {
    /// Registry ids this pass implements (`razor.blur.gaussian`, ...).
    fn kinds(&self) -> &'static [&'static str];
    fn apply(&self, ctx: &mut PassCtx, effect: &ResolvedEffect, input: &Frame, output: &Frame) -> anyhow::Result<()>;
}

/// Recycles frame textures by size.
#[derive(Default)]
pub struct TexturePool {
    free: Vec<Frame>,
}

impl TexturePool {
    pub fn get(&mut self, gpu: &Gpu, width: u32, height: u32) -> Frame {
        if let Some(i) = self.free.iter().position(|f| f.width == width && f.height == height) {
            return self.free.swap_remove(i);
        }
        Frame::new(gpu, width, height, "pooled frame")
    }
    pub fn put(&mut self, f: Frame) {
        if self.free.len() < 32 {
            self.free.push(f);
        }
    }
}

/// Open the GPU. `prefer` picks a backend ("dx12", "vulkan") or None for wgpu's default.
pub fn open(prefer: Option<&str>) -> anyhow::Result<Gpu> {
    let backends = match prefer {
        Some("dx12") => wgpu::Backends::DX12,
        Some("vulkan") => wgpu::Backends::VULKAN,
        Some("gl") => wgpu::Backends::GL,
        _ => wgpu::Backends::PRIMARY,
    };
    // wgpu 30: the descriptor is taken by value and has no Default (it can carry a display handle).
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends, ..wgpu::InstanceDescriptor::new_without_display_handle() });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("razor"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        ..Default::default()
    }))?;
    Ok(Gpu { device, queue, adapter_info: Arc::new(info) })
}

/// A transition between two layers. `from`/`to` are None for a fade from or to nothing
/// (the compositor then shows the layers below through the transparent side).
pub trait TransitionPass: Send + Sync {
    fn kinds(&self) -> &'static [&'static str];
    fn apply(
        &self,
        ctx: &mut PassCtx,
        kind: &str,
        params: &std::collections::BTreeMap<String, razor_core::Value>,
        progress: f32,
        from: Option<&Frame>,
        to: Option<&Frame>,
        output: &Frame,
    ) -> anyhow::Result<()>;
}

/// Draws a generator item (color matte, gradient, bars, noise) into `output`.
pub trait GeneratorPass: Send + Sync {
    fn kinds(&self) -> &'static [&'static str];
    fn apply(&self, ctx: &mut PassCtx, effect: &ResolvedEffect, output: &Frame) -> anyhow::Result<()>;
}

// Each effect crate exposes constructors the compositor calls once at startup:
//   razor_fx::passes(&Gpu) -> Vec<Box<dyn VideoPass>>
//   razor_fx::transitions(&Gpu) -> Vec<Box<dyn TransitionPass>>
//   razor_fx::generators(&Gpu) -> Vec<Box<dyn GeneratorPass>>
//   razor_color::passes(&Gpu) -> Vec<Box<dyn VideoPass>>
//   razor_color::Scopes (waveform, vectorscope, parade, histogram)
