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
//! - Uniforms: take them from `ctx.pool.uniform(gpu, bytes)`, not from one buffer rewritten
//!   with `queue.write_buffer` per `apply` (a pass that runs twice in one frame would see its
//!   last values twice; writes land before the frame's single submit).
//! - A pass's `input` and `output` are always `FRAME_FORMAT`. Uploaded media frames handed to
//!   the compositor may also be `Rgba8Unorm` (8-bit sources: same values, half the memory and
//!   bandwidth), and frames that are only drawn and sampled carry `FRAME_USAGE_RENDER` (no
//!   storage binding, which is much slower on the R7). Pass outputs keep `FRAME_USAGE`.
//!
//! The render agent owns this crate and may extend it. Changes to `VideoPass` or `PassCtx`
//! must stay source-compatible or be coordinated (see CLAUDE.md, "Shared contracts").

use razor_core::{Rate, ResolvedEffect, Time};
use std::sync::Arc;

pub mod health;

pub use wgpu;

pub const FRAME_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

pub const FRAME_USAGE: wgpu::TextureUsages = wgpu::TextureUsages::TEXTURE_BINDING
    .union(wgpu::TextureUsages::STORAGE_BINDING)
    .union(wgpu::TextureUsages::RENDER_ATTACHMENT)
    .union(wgpu::TextureUsages::COPY_SRC)
    .union(wgpu::TextureUsages::COPY_DST);

/// `FRAME_USAGE` without `STORAGE_BINDING`, for frames that are only drawn into and sampled
/// (uploaded media, the compositor's own targets). On the R7 a storage-capable Rgba16Float
/// texture loses fast clears (3.2 ms instead of 0.03 ms for a 1080x1920 clear on DX12) and
/// samples about 25% slower, so only frames a pass may write with a compute shader (pass
/// outputs from `TexturePool`) carry it. Never hand one of these to a pass as `output`.
pub const FRAME_USAGE_RENDER: wgpu::TextureUsages = wgpu::TextureUsages::TEXTURE_BINDING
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

/// `Gpu` plus the instance and adapter it came from, so the UI (eframe
/// `WgpuSetup::Existing`) can share this device instead of making a second one on the same card.
/// Kept out of `Gpu` itself so crates that build a `Gpu` by hand keep compiling.
#[derive(Clone)]
pub struct GpuContext {
    pub gpu: Gpu,
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    /// The device's lost flag. `open_context` installs Razor's error handler (errors are
    /// logged and counted, never a panic) and device-lost callback; see `health`.
    pub watch: Arc<health::DeviceWatch>,
}

impl Gpu {
    /// Block until everything submitted so far has finished on the GPU. Worker threads only
    /// (export, thumbnails, tests); never call this on the UI thread.
    pub fn wait(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }
    /// One line for logs: "AMD Radeon R7 200 Series (Dx12)".
    pub fn describe(&self) -> String {
        format!("{} ({:?})", self.adapter_info.name, self.adapter_info.backend)
    }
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
        Frame::with_usage(gpu, width, height, label, FRAME_USAGE)
    }
    /// A frame with other usages (`FRAME_USAGE_RENDER` for draw-and-sample-only frames).
    pub fn with_usage(gpu: &Gpu, width: u32, height: u32, label: &str, usage: wgpu::TextureUsages) -> Frame {
        Frame::with_format(gpu, width, height, label, FRAME_FORMAT, usage)
    }
    /// Media frames only: 8-bit sources upload to `Rgba8Unorm` (same values, half the memory
    /// and bandwidth). Anything handed to a pass is `FRAME_FORMAT`.
    pub fn with_format(gpu: &Gpu, width: u32, height: u32, label: &str, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> Frame {
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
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
    /// The item's picture inside the frame in pixels (x, y, w, h): where a clip's own pixels
    /// sit when it is letterboxed or pillarboxed on the canvas (a landscape clip on a vertical
    /// sequence). Effects placed by normalized position (a flare's light, a zoom center) use it
    /// so they land on the picture, not in the bars. Zero width or height: the whole frame.
    pub frame: [f32; 4],
}

impl PassCtx<'_> {
    /// `frame`, or the whole output when unset.
    pub fn picture(&self) -> [f32; 4] {
        let [x, y, w, h] = self.frame;
        if w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() { [x, y, w, h] } else { [0.0, 0.0, self.width as f32, self.height as f32] }
    }
}

pub trait VideoPass: Send + Sync {
    /// Registry ids this pass implements (`razor.blur.gaussian`, ...).
    fn kinds(&self) -> &'static [&'static str];
    fn apply(&self, ctx: &mut PassCtx, effect: &ResolvedEffect, input: &Frame, output: &Frame) -> anyhow::Result<()>;
}

/// Recycles frame textures by size, and hands out per-frame uniform space.
///
/// Uniforms: a pass that keeps one uniform buffer and calls `queue.write_buffer` on it per
/// `apply` breaks when it runs twice in one frame (two clips with the same effect): both writes
/// land before the frame's single submit, so both draws see the last values. Use
/// `ctx.pool.uniform(gpu, bytes)` instead: every call gets its own slice, valid until the
/// compositor's next frame.
#[derive(Default)]
pub struct TexturePool {
    free: Vec<Frame>,
    arena: UniformArena,
}

/// A slice of a uniform buffer: bind it with `as_binding()`.
#[derive(Clone)]
pub struct UniformSlice {
    pub buffer: wgpu::Buffer,
    pub offset: u64,
    pub size: u64,
}

impl UniformSlice {
    pub fn as_binding(&self) -> wgpu::BindingResource<'_> {
        wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &self.buffer, offset: self.offset, size: wgpu::BufferSize::new(self.size) })
    }
}

const ARENA_CHUNK: u64 = 64 * 1024;

#[derive(Default)]
struct UniformArena {
    chunks: Vec<wgpu::Buffer>,
    chunk: usize,
    offset: u64,
}

impl TexturePool {
    /// Copy `bytes` into fresh uniform space for this frame (256-byte aligned slices).
    pub fn uniform(&mut self, gpu: &Gpu, bytes: &[u8]) -> UniformSlice {
        let a = &mut self.arena;
        let size = (bytes.len() as u64).max(16).div_ceil(16) * 16;
        let align = (gpu.device.limits().min_uniform_buffer_offset_alignment as u64).max(256);
        let cap = ARENA_CHUNK.max(size);
        if a.chunks.is_empty() || a.offset + size > a.chunks[a.chunk].size() {
            if !a.chunks.is_empty() {
                a.chunk += 1;
            }
            a.offset = 0;
            if a.chunk >= a.chunks.len() || a.chunks[a.chunk].size() < size {
                let b = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("razor pass uniforms"),
                    size: cap,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                if a.chunk >= a.chunks.len() {
                    a.chunks.push(b);
                } else {
                    a.chunks[a.chunk] = b;
                }
            }
        }
        let buffer = a.chunks[a.chunk].clone();
        let offset = a.offset;
        // write_buffer wants a multiple of 4 bytes; uniform structs nearly always are.
        let whole = bytes.len() / 4 * 4;
        if whole > 0 {
            gpu.queue.write_buffer(&buffer, offset, &bytes[..whole]);
        }
        if whole < bytes.len() {
            let mut tail = [0u8; 4];
            tail[..bytes.len() - whole].copy_from_slice(&bytes[whole..]);
            gpu.queue.write_buffer(&buffer, offset + whole as u64, &tail);
        }
        a.offset = (offset + size).div_ceil(align) * align;
        UniformSlice { buffer, offset, size }
    }

    /// Start a new frame's uniform space. The compositor calls this once per rendered frame,
    /// after the previous frame was submitted.
    pub fn begin_frame(&mut self) {
        self.arena.chunk = 0;
        self.arena.offset = 0;
    }

    /// A `FRAME_USAGE` frame (passes may write it with compute shaders).
    pub fn get(&mut self, gpu: &Gpu, width: u32, height: u32) -> Frame {
        self.get_with(gpu, width, height, FRAME_USAGE)
    }
    /// A `FRAME_USAGE_RENDER` frame: draw into it and sample it, nothing else.
    pub fn get_render(&mut self, gpu: &Gpu, width: u32, height: u32) -> Frame {
        self.get_with(gpu, width, height, FRAME_USAGE_RENDER)
    }
    fn get_with(&mut self, gpu: &Gpu, width: u32, height: u32, usage: wgpu::TextureUsages) -> Frame {
        self.get_format(gpu, width, height, FRAME_FORMAT, usage)
    }
    /// Any format and usage (media frames in `Rgba8Unorm`).
    pub fn get_format(&mut self, gpu: &Gpu, width: u32, height: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> Frame {
        if let Some(i) = self
            .free
            .iter()
            .position(|f| f.width == width && f.height == height && f.texture.usage() == usage && f.texture.format() == format)
        {
            return self.free.swap_remove(i);
        }
        Frame::with_format(gpu, width, height, "pooled frame", format, usage)
    }
    /// Return a frame from `get` or `get_render` (it remembers which).
    pub fn put(&mut self, f: Frame) {
        if self.free.len() < 32 {
            self.free.push(f);
        }
    }
}

/// How to pick the GPU.
#[derive(Clone, Debug, Default)]
pub struct OpenOptions {
    /// "dx12", "vulkan", "gl", or None for Vulkan first, then DX12. On Baron's PC (probe,
    /// 2026-12-08) Vulkan enumerates in 0.3 s against 6.6 s for DX12 (DXGI wakes every card)
    /// and runs the same passes about 1.6x faster.
    pub backend: Option<String>,
    /// Case-insensitive substring of the adapter name ("R7", "Intel"). None picks the best
    /// card that isn't on the avoid list. The `RAZOR_GPU` environment variable fills this when
    /// it's None.
    pub adapter: Option<String>,
}

/// Cards Razor never picks on its own. The GT 730 in Baron's PC resets (TDR) under heavy work.
pub const AVOID_ADAPTERS: &[&str] = &["GT 730"];

fn backends_for(name: Option<&str>) -> wgpu::Backends {
    match name.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("dx12" | "d3d12") => wgpu::Backends::DX12,
        Some("vulkan" | "vk") => wgpu::Backends::VULKAN,
        Some("gl" | "gles") => wgpu::Backends::GL,
        _ => wgpu::Backends::DX12 | wgpu::Backends::VULKAN,
    }
}

fn new_instance(backends: wgpu::Backends) -> wgpu::Instance {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = backends;
    // Debug builds turn validation on by default. It costs a lot on this card and floods the
    // log; RAZOR_GPU_DEBUG=1 brings it back.
    if std::env::var_os("RAZOR_GPU_DEBUG").is_none() {
        desc.flags = wgpu::InstanceFlags::empty();
    } else {
        desc.flags = wgpu::InstanceFlags::debugging();
    }
    wgpu::Instance::new(desc)
}

/// Every adapter on these backends (for the probe and the Settings page).
pub fn list_adapters(backend: Option<&str>) -> Vec<wgpu::AdapterInfo> {
    let b = backends_for(backend);
    let instance = new_instance(b);
    pollster::block_on(instance.enumerate_adapters(b)).into_iter().map(|a| a.get_info()).collect()
}

/// Score for the automatic choice. Higher wins; None means never pick it automatically.
pub fn adapter_score(info: &wgpu::AdapterInfo) -> Option<i32> {
    let lname = info.name.to_ascii_lowercase();
    if AVOID_ADAPTERS.iter().any(|a| lname.contains(&a.to_ascii_lowercase())) {
        return None;
    }
    if lname.contains("basic render") || lname.contains("llvmpipe") || lname.contains("swiftshader") {
        return None;
    }
    let mut s = match info.device_type {
        wgpu::DeviceType::DiscreteGpu => 100,
        wgpu::DeviceType::IntegratedGpu => 50,
        wgpu::DeviceType::Other => 10,
        wgpu::DeviceType::VirtualGpu => 5,
        wgpu::DeviceType::Cpu => return None,
    };
    // AMD drives the monitors on Baron's PC (and the helper); prefer it over other cards.
    if info.vendor == 0x1002 {
        s += 20;
    }
    if info.backend == wgpu::Backend::Vulkan {
        s += 2;
    }
    Some(s)
}

/// Open the GPU. `prefer` picks a backend ("dx12", "vulkan") or None for the default choice.
pub fn open(prefer: Option<&str>) -> anyhow::Result<Gpu> {
    open_with(&OpenOptions { backend: prefer.map(str::to_string), adapter: None })
}

pub fn open_with(opts: &OpenOptions) -> anyhow::Result<Gpu> {
    open_context(opts).map(|c| c.gpu)
}

/// Like `open_with`, keeping the instance and adapter (the UI shares the device with eframe).
pub fn open_context(opts: &OpenOptions) -> anyhow::Result<GpuContext> {
    if opts.backend.is_none() {
        // Vulkan alone first: a DX12 instance costs seconds of adapter enumeration here.
        let vk = OpenOptions { backend: Some("vulkan".into()), adapter: opts.adapter.clone() };
        if let Ok(g) = open_context(&vk) {
            return Ok(g);
        }
        let dx = OpenOptions { backend: Some("dx12".into()), adapter: opts.adapter.clone() };
        return open_context(&dx);
    }
    let backends = backends_for(opts.backend.as_deref());
    let instance = new_instance(backends);
    let adapters = pollster::block_on(instance.enumerate_adapters(backends));
    let wanted = opts.adapter.clone().or_else(|| std::env::var("RAZOR_GPU").ok()).filter(|s| !s.is_empty());
    let adapter = match &wanted {
        Some(w) => {
            let w = w.to_ascii_lowercase();
            adapters
                .into_iter()
                .filter(|a| a.get_info().name.to_ascii_lowercase().contains(&w))
                .max_by_key(|a| adapter_score(&a.get_info()).unwrap_or(0))
                .ok_or_else(|| anyhow::anyhow!("no GPU adapter matches {w:?}"))?
        }
        None => adapters
            .into_iter()
            .filter_map(|a| adapter_score(&a.get_info()).map(|s| (s, a)))
            .max_by_key(|(s, _)| *s)
            .map(|(_, a)| a)
            .ok_or_else(|| anyhow::anyhow!("no usable GPU adapter"))?,
    };
    let info = adapter.get_info();
    let optional = wgpu::Features::TIMESTAMP_QUERY
        | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
        | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM;
    let required_features = adapter.features() & optional;
    let lim = adapter.limits();
    let mut required_limits = wgpu::Limits::default();
    // 4K frames and 16K-wide filmstrips need more than the 8192 default when the card has it.
    required_limits.max_texture_dimension_2d = lim.max_texture_dimension_2d.max(4096);
    required_limits.max_buffer_size = lim.max_buffer_size;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("razor"),
        required_features,
        required_limits,
        ..Default::default()
    }))?;
    let watch = health::watch_device(&device, &format!("{} ({:?})", info.name, info.backend));
    Ok(GpuContext { gpu: Gpu { device, queue, adapter_info: Arc::new(info) }, instance, adapter, watch })
}

/// Fullscreen triangle vertex shader for passes. Paste it into a WGSL module and use
/// `vs_fullscreen` as the vertex entry point; `uv` is 0..1 with (0, 0) at the top left.
pub const FULLSCREEN_WGSL: &str = r#"
struct FsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};
@vertex
fn vs_fullscreen(@builtin(vertex_index) i: u32) -> FsOut {
    var o: FsOut;
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    o.uv = vec2<f32>(x, y);
    return o;
}
"#;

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
