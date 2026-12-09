//! GPU plumbing shared by every pass in the crate: one bind group layout (uniforms, three
//! textures, a sampler), a uniform ring written with `queue.write_buffer`, a 1x1 transparent
//! stand-in texture, and pipelines compiled lazily (one per fragment entry point).
//!
//! Every draw is "full-screen triangle into a Rgba16Float target", so all passes go through
//! `Kit::draw`. Playback never creates GPU buffers per frame.

use bytemuck::{Pod, Zeroable};
use razor_gpu::{wgpu, Frame, Gpu, FRAME_FORMAT};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

const SLOT: u64 = 256;
/// Uniform slots in the ring. A slot is reused only after this many draws, far more than one
/// frame ever issues, so a slot is never rewritten before the GPU has read it.
const SLOTS: u64 = 4096;

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Uni {
    p: [[f32; 4]; 16],
}

/// Max params per draw (p[3..16]).
pub(crate) const MAX_PARAMS: usize = 13;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Samp {
    /// Bilinear, clamp to edge.
    Linear,
    /// Bilinear, mirrored repeat (zooms, shakes and spins that uncover the frame edge).
    Mirror,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Module {
    Blur,
    Fx,
    Trans,
    Gen,
}

const MODULE_COUNT: usize = 4;

impl Module {
    fn source(self) -> &'static str {
        match self {
            Module::Blur => concat!(include_str!("shaders/common.wgsl"), include_str!("shaders/blur.wgsl")),
            Module::Fx => concat!(include_str!("shaders/common.wgsl"), include_str!("shaders/fx.wgsl")),
            Module::Trans => concat!(include_str!("shaders/common.wgsl"), include_str!("shaders/trans.wgsl")),
            Module::Gen => concat!(include_str!("shaders/common.wgsl"), include_str!("shaders/gen.wgsl")),
        }
    }
}

macro_rules! programs {
    ($($name:ident = $module:ident $entry:literal),* $(,)?) => {
        /// Every fragment entry point in the crate.
        #[derive(Copy, Clone, Debug, PartialEq, Eq)]
        pub(crate) enum Prog { $($name),* }
        impl Prog {
            pub(crate) const ALL: &'static [Prog] = &[$(Prog::$name),*];
            fn module(self) -> Module {
                match self { $(Prog::$name => Module::$module),* }
            }
            pub(crate) fn entry(self) -> &'static str {
                match self { $(Prog::$name => $entry),* }
            }
        }
    };
}

programs! {
    Down4 = Blur "fs_down4",
    Down2 = Blur "fs_down2",
    Gauss = Blur "fs_gauss",
    RgbSplit = Fx "fs_rgb_split",
    Glitch = Fx "fs_glitch",
    Vhs = Fx "fs_vhs",
    Xform = Fx "fs_xform",
    LeakField = Fx "fs_leak_field",
    Leak = Fx "fs_leak",
    Flare = Fx "fs_flare",
    Letterbox = Fx "fs_letterbox",
    Duotone = Fx "fs_duotone",
    Halftone = Fx "fs_halftone",
    PixelSort = Fx "fs_pixel_sort",
    SpeedLines = Fx "fs_speed_lines",
    TiltShift = Fx "fs_tilt_shift",
    EdgeGlow = Fx "fs_edge_glow",
    Flash = Fx "fs_flash",
    Strobe = Fx "fs_strobe",
    Pick = Trans "fs_pick",
    WhipPan = Trans "fs_whip_pan",
    TGlitch = Trans "fs_tglitch",
    TZoom = Trans "fs_tzoom",
    Spin = Trans "fs_spin",
    TLeakField = Trans "fs_tleak_field",
    TLeak = Trans "fs_tleak",
    TFlash = Trans "fs_tflash",
    Shape = Trans "fs_shape",
    Doors = Trans "fs_doors",
    Ink = Trans "fs_ink",
    Slide = Trans "fs_slide",
    Flip = Trans "fs_flip",
    Mesh = Gen "fs_mesh",
    Grain = Gen "fs_grain",
    Bokeh = Gen "fs_bokeh",
    Grid = Gen "fs_grid",
}

pub(crate) struct Kit {
    pub gpu: Gpu,
    layout: wgpu::BindGroupLayout,
    pipe_layout: wgpu::PipelineLayout,
    ring: wgpu::Buffer,
    next: AtomicU64,
    linear: wgpu::Sampler,
    mirror: wgpu::Sampler,
    /// 1x1 transparent texture standing in for a missing input.
    pub empty: Frame,
    modules: [OnceLock<wgpu::ShaderModule>; MODULE_COUNT],
    pipes: Vec<OnceLock<wgpu::RenderPipeline>>,
}

/// One Kit per device, shared by the effect, transition and generator passes.
pub(crate) fn kit(gpu: &Gpu) -> Arc<Kit> {
    static KITS: Mutex<Vec<Weak<Kit>>> = Mutex::new(Vec::new());
    let mut kits = KITS.lock().unwrap_or_else(|e| e.into_inner());
    kits.retain(|k| k.strong_count() > 0);
    // Device ids repeat across wgpu instances (each test opens its own), so also require the
    // same `open()` call: clones of one Gpu share their adapter info Arc.
    if let Some(k) = kits.iter().filter_map(|k| k.upgrade()).find(|k| k.gpu.device == gpu.device && Arc::ptr_eq(&k.gpu.adapter_info, &gpu.adapter_info)) {
        return k;
    }
    let k = Arc::new(Kit::new(gpu));
    kits.push(Arc::downgrade(&k));
    k
}

impl Kit {
    fn new(gpu: &Gpu) -> Kit {
        let d = &gpu.device;
        let tex = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("razor-fx-extra"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(SLOT),
                    },
                    count: None,
                },
                tex(1),
                tex(2),
                tex(4),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipe_layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("razor-fx-extra"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let ring = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("razor-fx-extra uniforms"),
            size: SLOT * SLOTS,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = |mode: wgpu::AddressMode| {
            d.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("razor-fx-extra"),
                address_mode_u: mode,
                address_mode_v: mode,
                address_mode_w: mode,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            })
        };
        let linear = sampler(wgpu::AddressMode::ClampToEdge);
        let mirror = sampler(wgpu::AddressMode::MirrorRepeat);
        let empty = Frame::new(gpu, 1, 1, "razor-fx-extra empty");
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &empty.texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &[0u8; 8],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(8), rows_per_image: Some(1) },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        Kit {
            gpu: gpu.clone(),
            layout,
            pipe_layout,
            ring,
            next: AtomicU64::new(0),
            linear,
            mirror,
            empty,
            modules: Default::default(),
            pipes: Prog::ALL.iter().map(|_| OnceLock::new()).collect(),
        }
    }

    fn module(&self, m: Module) -> &wgpu::ShaderModule {
        self.modules[m as usize].get_or_init(|| {
            self.gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("razor-fx-extra"),
                source: wgpu::ShaderSource::Wgsl(m.source().into()),
            })
        })
    }

    pub(crate) fn pipeline(&self, p: Prog) -> &wgpu::RenderPipeline {
        self.pipes[p as usize].get_or_init(|| {
            let module = self.module(p.module());
            self.gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(p.entry()),
                layout: Some(&self.pipe_layout),
                vertex: wgpu::VertexState { module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(p.entry()),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: FRAME_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    }

    /// Compile every pipeline now (from a background thread at startup).
    pub(crate) fn warm_up(&self) {
        for &p in Prog::ALL {
            self.pipeline(p);
        }
    }

    /// Full-screen draw of `prog` into `target`, reading `a`, `b` and `c`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw3(&self, enc: &mut wgpu::CommandEncoder, prog: Prog, target: &Frame, a: &Frame, b: &Frame, c: &Frame, samp: Samp, params: &[[f32; 4]]) {
        debug_assert!(params.len() <= MAX_PARAMS);
        let dims = |f: &Frame| {
            let (w, h) = (f.width.max(1) as f32, f.height.max(1) as f32);
            [w, h, 1.0 / w, 1.0 / h]
        };
        let mut un = Uni::zeroed();
        un.p[0] = dims(target);
        un.p[1] = dims(a);
        un.p[2] = dims(b);
        let n = params.len().min(MAX_PARAMS);
        un.p[3..3 + n].copy_from_slice(&params[..n]);
        let slot = self.next.fetch_add(1, Ordering::Relaxed) % SLOTS;
        self.gpu.queue.write_buffer(&self.ring, slot * SLOT, bytemuck::bytes_of(&un));
        let bg = self.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &self.ring, offset: slot * SLOT, size: wgpu::BufferSize::new(SLOT) }),
                },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&a.view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&b.view) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&c.view) },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(match samp {
                        Samp::Linear => &self.linear,
                        Samp::Mirror => &self.mirror,
                    }),
                },
            ],
        });
        let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(prog.entry()),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        rp.set_pipeline(self.pipeline(prog));
        rp.set_bind_group(0, &bg, &[]);
        rp.draw(0..3, 0..1);
    }

    /// `draw3` with the third texture unused.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw(&self, enc: &mut wgpu::CommandEncoder, prog: Prog, target: &Frame, a: &Frame, b: &Frame, samp: Samp, params: &[[f32; 4]]) {
        self.draw3(enc, prog, target, a, b, b, samp, params)
    }

    /// Plain copy (an effect at zero strength, a transition at its ends).
    pub(crate) fn copy(&self, enc: &mut wgpu::CommandEncoder, src: &Frame, dst: &Frame) {
        if src.width == dst.width && src.height == dst.height {
            enc.copy_texture_to_texture(
                src.texture.as_image_copy(),
                dst.texture.as_image_copy(),
                wgpu::Extent3d { width: src.width, height: src.height, depth_or_array_layers: 1 },
            );
        } else {
            self.draw(enc, Prog::Pick, dst, src, src, Samp::Linear, &[[0.0; 4]]);
        }
    }
}

/// Premultiply a straight sRGB color for a shader.
pub(crate) fn premul(c: razor_core::Rgba) -> [f32; 4] {
    [c.r * c.a, c.g * c.a, c.b * c.a, c.a]
}

/// Straight sRGB color to linear light (alpha in w).
pub(crate) fn linear(c: razor_core::Rgba) -> [f32; 4] {
    let f = |x: f32| if x <= 0.04045 { x / 12.92 } else { ((x.max(0.0) + 0.055) / 1.055).powf(2.4) };
    [f(c.r), f(c.g), f(c.b), c.a]
}

pub(crate) fn straight(c: razor_core::Rgba) -> [f32; 4] {
    [c.r, c.g, c.b, c.a]
}

/// Straight sRGB color to OKLab (for perceptual blends done in the shader).
pub(crate) fn oklab(c: razor_core::Rgba) -> [f32; 4] {
    let l = linear(c);
    let (r, g, b) = (l[0], l[1], l[2]);
    let lm = 0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b;
    let mm = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b;
    let sm = 0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b;
    let (l3, m3, s3) = (lm.max(0.0).cbrt(), mm.max(0.0).cbrt(), sm.max(0.0).cbrt());
    [
        0.210_454_26 * l3 + 0.793_617_8 * m3 - 0.004_072_047 * s3,
        1.977_998_5 * l3 - 2.428_592_2 * m3 + 0.450_593_7 * s3,
        0.025_904_037 * l3 + 0.782_771_77 * m3 - 0.808_675_77 * s3,
        c.a,
    ]
}
