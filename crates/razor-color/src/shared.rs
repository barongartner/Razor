//! Plumbing every color pass shares: one uniform ring buffer, samplers, dummy textures and the
//! fullscreen pipelines (compiled lazily, or ahead of time on a background thread).
//!
//! Hot path per `apply`: one `write_buffer` into the ring (no buffer allocation), one bind group
//! and one render pass. Pipelines and samplers are created once.

use razor_gpu::{FRAME_FORMAT, Gpu, wgpu};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Bytes per uniform slot. Every pass uniform fits in 16 vec4s.
pub(crate) const SLOT: u64 = 256;
/// Slots in the ring. Two submissions would need over 4096 color draws in one frame to collide.
const RING_SLOTS: u64 = 4096;

pub(crate) type Uniform = [f32; 64];

/// Color math WGSL shared by fullscreen and compute shaders.
pub(crate) const COLOR_WGSL: &str = include_str!("shaders/color.wgsl");

/// Extra bindings a shader takes after the three common ones (0 src, 1 sampler, 2 uniform).
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum Extra {
    Tex2d,
    Tex3d,
    Sampler,
}

macro_rules! shaders {
    ($($name:ident => $file:literal [$($extra:ident),*]),* $(,)?) => {
        #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
        #[repr(usize)]
        pub(crate) enum Shader { $($name),* }
        impl Shader {
            pub(crate) const ALL: &'static [Shader] = &[$(Shader::$name),*];
            pub(crate) fn source(self) -> &'static str {
                match self { $(Shader::$name => include_str!(concat!("shaders/", $file))),* }
            }
            pub(crate) fn extras(self) -> &'static [Extra] {
                match self { $(Shader::$name => &[$(Extra::$extra),*]),* }
            }
        }
    };
}

/// Single-channel scratch format for mattes (a quarter of a frame's bandwidth).
pub(crate) const MATTE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;

impl Shader {
    fn target(self) -> wgpu::TextureFormat {
        match self {
            Shader::QualMatte | Shader::QualBlur => MATTE_FORMAT,
            _ => FRAME_FORMAT,
        }
    }
}

shaders! {
    Basic => "basic.wgsl" [],
    Wheels => "wheels.wgsl" [],
    Curves => "curves.wgsl" [Tex2d],
    HueCurves => "hue_curves.wgsl" [Tex2d, Sampler],
    Lut => "lut.wgsl" [Tex3d, Tex2d],
    Creative => "creative.wgsl" [Tex3d],
    QualMatte => "qual_matte.wgsl" [],
    QualBlur => "qual_blur.wgsl" [],
    QualApply => "qual_apply.wgsl" [Tex2d],
    Vignette => "vignette.wgsl" [],
    Bw => "bw.wgsl" [],
    Tint => "tint.wgsl" [],
    Match => "match.wgsl" [],
    Auto => "auto.wgsl" [],
    Split => "split.wgsl" [Tex2d],
}

pub(crate) struct FsPipe {
    pub pipeline: wgpu::RenderPipeline,
    pub layout: wgpu::BindGroupLayout,
    pub extras: &'static [Extra],
}

pub(crate) enum Bind<'a> {
    View(&'a wgpu::TextureView),
    Sampler(&'a wgpu::Sampler),
}

pub(crate) struct Shared {
    pub gpu: Gpu,
    ring: wgpu::Buffer,
    cursor: AtomicU64,
    pub linear_clamp: wgpu::Sampler,
    pub linear_repeat: wgpu::Sampler,
    pub dummy_2d: wgpu::TextureView,
    pub dummy_3d: wgpu::TextureView,
    pipes: Vec<OnceLock<FsPipe>>,
}

impl Shared {
    pub fn new(gpu: &Gpu) -> Shared {
        let d = &gpu.device;
        let ring = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("razor-color uniform ring"),
            size: SLOT * RING_SLOTS,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = |label, mode| {
            d.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(label),
                address_mode_u: mode,
                address_mode_v: mode,
                address_mode_w: mode,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Nearest,
                ..Default::default()
            })
        };
        let linear_clamp = sampler("razor-color clamp", wgpu::AddressMode::ClampToEdge);
        let linear_repeat = sampler("razor-color repeat", wgpu::AddressMode::Repeat);
        let dummy_2d = make_texture(gpu, wgpu::TextureDimension::D2, [1, 1, 1], &[0u16; 4], "razor-color dummy 2d");
        let dummy_3d = make_texture(gpu, wgpu::TextureDimension::D3, [2, 2, 2], &identity_lut_f16(2), "razor-color identity 3d");
        Shared {
            gpu: gpu.clone(),
            ring,
            cursor: AtomicU64::new(0),
            linear_clamp,
            linear_repeat,
            dummy_2d: dummy_2d.1,
            dummy_3d: dummy_3d.1,
            pipes: Shader::ALL.iter().map(|_| OnceLock::new()).collect(),
        }
    }

    pub fn pipe(&self, s: Shader) -> &FsPipe {
        self.pipes[s as usize].get_or_init(|| build_pipe(&self.gpu, s))
    }

    /// Compiles every pipeline now (call from a background thread at startup).
    pub fn warm(&self) {
        for &s in Shader::ALL {
            self.pipe(s);
        }
    }

    /// Writes a uniform into the next ring slot and returns its dynamic offset.
    pub fn push_uniform(&self, u: &Uniform) -> u32 {
        let slot = self.cursor.fetch_add(1, Ordering::Relaxed) % RING_SLOTS;
        let off = slot * SLOT;
        self.gpu.queue.write_buffer(&self.ring, off, bytemuck::cast_slice(u));
        off as u32
    }

    /// Fullscreen draw of `s` from `input` into `output`.
    pub fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        s: Shader,
        input: &wgpu::TextureView,
        extras: &[Bind],
        u: &Uniform,
        output: &wgpu::TextureView,
    ) {
        let pipe = self.pipe(s);
        debug_assert_eq!(extras.len(), pipe.extras.len(), "{s:?} extra bindings");
        let off = self.push_uniform(u);
        let mut entries = Vec::with_capacity(3 + extras.len());
        entries.push(wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(input) });
        entries.push(wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.linear_clamp) });
        entries.push(wgpu::BindGroupEntry {
            binding: 2,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &self.ring,
                offset: 0,
                size: wgpu::BufferSize::new(SLOT),
            }),
        });
        for (i, e) in extras.iter().enumerate() {
            let resource = match e {
                Bind::View(v) => wgpu::BindingResource::TextureView(v),
                Bind::Sampler(s) => wgpu::BindingResource::Sampler(s),
            };
            entries.push(wgpu::BindGroupEntry { binding: 3 + i as u32, resource });
        }
        let bg = self.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("razor-color pass"),
            layout: &pipe.layout,
            entries: &entries,
        });
        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("razor-color pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: output,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        rp.set_pipeline(&pipe.pipeline);
        rp.set_bind_group(0, &bg, &[off]);
        rp.draw(0..3, 0..1);
    }
}

fn build_pipe(gpu: &Gpu, s: Shader) -> FsPipe {
    let d = &gpu.device;
    let src = format!("{}\n{}\n{}", include_str!("shaders/fs.wgsl"), COLOR_WGSL, s.source());
    let module = d.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("razor-color shader"),
        source: wgpu::ShaderSource::Wgsl(src.into()),
    });
    let fs = wgpu::ShaderStages::FRAGMENT;
    let tex = |binding, dim| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: fs,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: dim,
            multisampled: false,
        },
        count: None,
    };
    let sampler = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: fs,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    };
    let mut entries = vec![
        tex(0, wgpu::TextureViewDimension::D2),
        sampler(1),
        wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: fs,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: wgpu::BufferSize::new(SLOT),
            },
            count: None,
        },
    ];
    for (i, e) in s.extras().iter().enumerate() {
        let b = 3 + i as u32;
        entries.push(match e {
            Extra::Tex2d => tex(b, wgpu::TextureViewDimension::D2),
            Extra::Tex3d => tex(b, wgpu::TextureViewDimension::D3),
            Extra::Sampler => sampler(b),
        });
    }
    let layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("razor-color layout"), entries: &entries });
    let pl = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("razor-color pipeline layout"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("razor-color pipeline"),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format: s.target(), blend: None, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    });
    FsPipe { pipeline, layout, extras: s.extras() }
}

/// Uniform builder: packs vec4s in order.
pub(crate) struct U {
    pub data: Uniform,
    n: usize,
}

impl U {
    pub fn new() -> U {
        U { data: [0.0; 64], n: 0 }
    }
    pub fn v4(mut self, a: f32, b: f32, c: f32, d: f32) -> U {
        self.data[self.n..self.n + 4].copy_from_slice(&[a, b, c, d]);
        self.n += 4;
        self
    }
    pub fn v3(self, v: [f32; 3], w: f32) -> U {
        self.v4(v[0], v[1], v[2], w)
    }
    /// A row-major 3x3 matrix as three vec4 rows.
    pub fn m3(self, m: &[[f32; 3]; 3]) -> U {
        self.v3(m[0], 0.0).v3(m[1], 0.0).v3(m[2], 0.0)
    }
}

/// Rgba16Float data for an identity 3D LUT of size n (r fastest).
pub(crate) fn identity_lut_f16(n: usize) -> Vec<u16> {
    let mut v = Vec::with_capacity(n * n * n * 4);
    let s = (n - 1) as f32;
    for b in 0..n {
        for g in 0..n {
            for r in 0..n {
                v.extend([r as f32 / s, g as f32 / s, b as f32 / s, 1.0].map(crate::math::f16_bits));
            }
        }
    }
    v
}

/// Creates an Rgba16Float texture filled with `data` (4 halves per texel).
pub(crate) fn make_texture(gpu: &Gpu, dim: wgpu::TextureDimension, size: [u32; 3], data: &[u16], label: &str) -> (wgpu::Texture, wgpu::TextureView) {
    let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: size[2] },
        mip_level_count: 1,
        sample_count: 1,
        dimension: dim,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    write_texture(gpu, &tex, size, data);
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    (tex, view)
}

pub(crate) fn write_texture(gpu: &Gpu, tex: &wgpu::Texture, size: [u32; 3], data: &[u16]) {
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        bytemuck::cast_slice(data),
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size[0] * 8), rows_per_image: Some(size[1]) },
        wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: size[2] },
    );
}

/// A small LRU of baked lookup textures keyed by a content hash, so curves and LUTs are baked
/// only when their values change. When full, the least recently used texture is rewritten
/// rather than a new one created.
pub(crate) struct BakeCache {
    cap: usize,
    clock: u64,
    entries: Vec<BakeEntry>,
}

struct BakeEntry {
    key: u64,
    used: u64,
    tex: wgpu::Texture,
    view: wgpu::TextureView,
}

impl BakeCache {
    pub fn new(cap: usize) -> BakeCache {
        BakeCache { cap, clock: 0, entries: Vec::new() }
    }

    /// The view for `key`, baking `data` into a `size` 2D Rgba16Float texture on a miss.
    pub fn get_2d(&mut self, gpu: &Gpu, key: u64, size: [u32; 2], bake: impl FnOnce() -> Vec<u16>) -> wgpu::TextureView {
        self.clock += 1;
        let now = self.clock;
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == key) {
            e.used = now;
            return e.view.clone();
        }
        let data = bake();
        let ext = [size[0], size[1], 1];
        if self.entries.len() < self.cap {
            let (tex, view) = make_texture(gpu, wgpu::TextureDimension::D2, ext, &data, "razor-color baked lut");
            self.entries.push(BakeEntry { key, used: now, tex, view: view.clone() });
            return view;
        }
        let e = self.entries.iter_mut().min_by_key(|e| e.used).expect("cap > 0");
        write_texture(gpu, &e.tex, ext, &data);
        e.key = key;
        e.used = now;
        e.view.clone()
    }
}

pub(crate) fn hash_of(f: impl FnOnce(&mut std::collections::hash_map::DefaultHasher)) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    f(&mut h);
    h.finish()
}
