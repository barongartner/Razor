//! Small GPU helpers shared by the compositor passes: a per-frame uniform ring with dynamic
//! offsets, bind group layouts, a bind group cache, pipeline builders and a scratch texture
//! pool for formats other than `FRAME_FORMAT`.

use razor_gpu::{wgpu, Gpu, FRAME_FORMAT};
use std::collections::HashMap;

/// Every uniform block is bound with this size (the biggest struct, the mask block, fits).
pub const UBO_SIZE: u64 = 2048;
const RING_START: u64 = 256 * 1024;

/// Per-frame uniform storage. `push` copies a struct into a CPU buffer and returns its dynamic
/// offset; `flush` uploads everything once before the frame's submit.
pub struct UniformRing {
    pub buf: wgpu::Buffer,
    cpu: Vec<u8>,
    cap: u64,
    align: u64,
    pub bind: wgpu::BindGroup,
}

impl UniformRing {
    pub fn new(gpu: &Gpu, layout: &wgpu::BindGroupLayout) -> UniformRing {
        let align = gpu.device.limits().min_uniform_buffer_offset_alignment.max(256) as u64;
        let (buf, bind) = Self::alloc(gpu, layout, RING_START);
        UniformRing { buf, cpu: Vec::with_capacity(RING_START as usize), cap: RING_START, align, bind }
    }
    fn alloc(gpu: &Gpu, layout: &wgpu::BindGroupLayout, cap: u64) -> (wgpu::Buffer, wgpu::BindGroup) {
        let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("razor uniform ring"),
            size: cap + UBO_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("razor uniform ring"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &buf, offset: 0, size: wgpu::BufferSize::new(UBO_SIZE) }),
            }],
        });
        (buf, bind)
    }
    /// Start a frame. Call before recording any pass that pushes uniforms.
    pub fn reset(&mut self) {
        self.cpu.clear();
    }
    pub fn push<T: bytemuck::Pod>(&mut self, v: &T) -> u32 {
        let off = self.cpu.len() as u64;
        let bytes = bytemuck::bytes_of(v);
        debug_assert!(bytes.len() as u64 <= UBO_SIZE);
        self.cpu.extend_from_slice(bytes);
        let next = (self.cpu.len() as u64).div_ceil(self.align) * self.align;
        self.cpu.resize(next as usize, 0);
        off as u32
    }
    /// True when this frame's pushes outgrew the buffer. The caller must re-record the frame
    /// after `grow` (offsets past the old end aren't bindable).
    pub fn overflowed(&self) -> bool {
        self.cpu.len() as u64 > self.cap
    }
    pub fn grow(&mut self, gpu: &Gpu, layout: &wgpu::BindGroupLayout) {
        let cap = (self.cpu.len() as u64 * 2).max(self.cap * 2);
        let (buf, bind) = Self::alloc(gpu, layout, cap);
        self.buf = buf;
        self.bind = bind;
        self.cap = cap;
    }
    pub fn flush(&self, gpu: &Gpu) {
        if !self.cpu.is_empty() {
            gpu.queue.write_buffer(&self.buf, 0, &self.cpu);
        }
    }
}

/// Texture binding kinds a layout slot can hold.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    /// Filterable float texture (frames).
    Float,
    /// Unfilterable float texture (Rg32Float distance fields), read with textureLoad.
    FloatNf,
    /// Unsigned integer plane (YUV upload), read with textureLoad.
    Uint,
}

/// Layout for group 1: the listed textures, then one filtering sampler.
pub fn texture_layout(gpu: &Gpu, slots: &[Slot], label: &str) -> wgpu::BindGroupLayout {
    let mut entries: Vec<wgpu::BindGroupLayoutEntry> = slots
        .iter()
        .enumerate()
        .map(|(i, s)| wgpu::BindGroupLayoutEntry {
            binding: i as u32,
            visibility: wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Texture {
                sample_type: match s {
                    Slot::Float => wgpu::TextureSampleType::Float { filterable: true },
                    Slot::FloatNf => wgpu::TextureSampleType::Float { filterable: false },
                    Slot::Uint => wgpu::TextureSampleType::Uint,
                },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        })
        .collect();
    entries.push(wgpu::BindGroupLayoutEntry {
        binding: slots.len() as u32,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    });
    gpu.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries: &entries })
}

pub fn ubo_layout(gpu: &Gpu) -> wgpu::BindGroupLayout {
    gpu.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("razor ubo"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: wgpu::BufferSize::new(UBO_SIZE),
            },
            count: None,
        }],
    })
}

/// Blend state for premultiplied "over".
pub const PREMUL_OVER: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
};

pub struct PipeDesc<'a> {
    pub label: &'a str,
    pub module: &'a wgpu::ShaderModule,
    pub vs: &'a str,
    pub fs: &'a str,
    pub layouts: &'a [&'a wgpu::BindGroupLayout],
    pub format: wgpu::TextureFormat,
    pub blend: Option<wgpu::BlendState>,
    pub strip: bool,
}

pub fn pipeline(gpu: &Gpu, d: PipeDesc) -> wgpu::RenderPipeline {
    let layouts: Vec<Option<&wgpu::BindGroupLayout>> = d.layouts.iter().map(|l| Some(*l)).collect();
    let layout = gpu.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(d.label), bind_group_layouts: &layouts, immediate_size: 0 });
    gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(d.label),
        layout: Some(&layout),
        vertex: wgpu::VertexState { module: d.module, entry_point: Some(d.vs), compilation_options: Default::default(), buffers: &[] },
        primitive: wgpu::PrimitiveState {
            topology: if d.strip { wgpu::PrimitiveTopology::TriangleStrip } else { wgpu::PrimitiveTopology::TriangleList },
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: d.module,
            entry_point: Some(d.fs),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format: d.format, blend: d.blend, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

pub fn shader(gpu: &Gpu, label: &str, src: &str) -> wgpu::ShaderModule {
    gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(src.into()) })
}

/// A render pass on `view`, cleared to `clear` or loaded when None.
pub fn begin<'e>(enc: &'e mut wgpu::CommandEncoder, view: &wgpu::TextureView, clear: Option<wgpu::Color>) -> wgpu::RenderPass<'e> {
    enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: None,
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: match clear {
                    Some(c) => wgpu::LoadOp::Clear(c),
                    None => wgpu::LoadOp::Load,
                },
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct BindKey {
    layout: u8,
    views: [Option<wgpu::TextureView>; 4],
}

/// Caches texture bind groups so steady playback creates none. Entries unused for a few
/// frames are dropped (they hold texture references).
pub struct BindCache {
    map: HashMap<BindKey, (wgpu::BindGroup, u64)>,
    frame: u64,
    pub sampler_linear: wgpu::Sampler,
}

impl BindCache {
    pub fn new(gpu: &Gpu) -> BindCache {
        let sampler_linear = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("razor linear clamp"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        BindCache { map: HashMap::new(), frame: 0, sampler_linear }
    }
    pub fn get(&mut self, gpu: &Gpu, layout_id: u8, layout: &wgpu::BindGroupLayout, views: &[&wgpu::TextureView]) -> wgpu::BindGroup {
        let mut key = BindKey { layout: layout_id, views: [None, None, None, None] };
        for (i, v) in views.iter().enumerate() {
            key.views[i] = Some((*v).clone());
        }
        let frame = self.frame;
        if let Some((bg, used)) = self.map.get_mut(&key) {
            *used = frame;
            return bg.clone();
        }
        let mut entries: Vec<wgpu::BindGroupEntry> = views
            .iter()
            .enumerate()
            .map(|(i, v)| wgpu::BindGroupEntry { binding: i as u32, resource: wgpu::BindingResource::TextureView(v) })
            .collect();
        entries.push(wgpu::BindGroupEntry { binding: views.len() as u32, resource: wgpu::BindingResource::Sampler(&self.sampler_linear) });
        let bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout, entries: &entries });
        self.map.insert(key, (bg.clone(), frame));
        bg
    }
    /// End of a frame: forget bind groups not used in the last two frames.
    pub fn end_frame(&mut self) {
        let f = self.frame;
        self.map.retain(|_, (_, used)| *used + 2 >= f);
        self.frame += 1;
    }
    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// A texture of any format, for scratch work (distance fields, masks).
pub struct Scratch {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
    pub format: wgpu::TextureFormat,
}

/// Pool for scratch textures keyed by size and format. Sizes are rounded up by callers so a
/// title that changes by a few pixels reuses the same textures.
#[derive(Default)]
pub struct ScratchPool {
    free: Vec<Scratch>,
}

impl ScratchPool {
    pub fn get(&mut self, gpu: &Gpu, width: u32, height: u32, format: wgpu::TextureFormat) -> Scratch {
        if let Some(i) = self.free.iter().position(|f| f.width == width && f.height == height && f.format == format) {
            return self.free.swap_remove(i);
        }
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("razor scratch"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        Scratch { texture, view, width, height, format }
    }
    pub fn put(&mut self, s: Scratch) {
        if self.free.len() >= 24 {
            self.free.remove(0);
        }
        self.free.push(s);
    }
}

/// Round a scratch size up so near-equal sizes share textures.
pub fn round_size(v: u32) -> u32 {
    v.max(1).div_ceil(32) * 32
}

pub fn is_frame_format(f: wgpu::TextureFormat) -> bool {
    f == FRAME_FORMAT
}
