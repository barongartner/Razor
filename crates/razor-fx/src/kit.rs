//! Shared GPU plumbing for every razor-fx pass: one bind group layout, a uniform ring, samplers,
//! a 1x1 transparent stand-in texture, and lazily compiled pipelines (one per fragment entry).
//!
//! A draw is always "full-screen triangle into a Rgba16Float target", so every pass in the
//! crate goes through `Kit::draw`. Uniforms land in a ring buffer through `queue.write_buffer`,
//! so playback never creates GPU buffers per frame.

use bytemuck::{Pod, Zeroable};
use razor_gpu::{wgpu, Frame, Gpu, FRAME_FORMAT};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    /// Bilinear, mirrored repeat (zoom transitions).
    Mirror,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Module {
    Blur,
    Stylize,
    Distort,
    Key,
    Trans,
    Gen,
}

const MODULE_COUNT: usize = 6;

impl Module {
    fn source(self) -> &'static str {
        match self {
            Module::Blur => concat!(include_str!("shaders/common.wgsl"), include_str!("shaders/blur.wgsl")),
            Module::Stylize => concat!(include_str!("shaders/common.wgsl"), include_str!("shaders/stylize.wgsl")),
            Module::Distort => concat!(include_str!("shaders/common.wgsl"), include_str!("shaders/distort.wgsl")),
            Module::Key => concat!(include_str!("shaders/common.wgsl"), include_str!("shaders/key.wgsl")),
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
            fn entry(self) -> &'static str {
                match self { $(Prog::$name => $entry),* }
            }
        }
    };
}

programs! {
    Down = Blur "fs_down",
    Sep = Blur "fs_sep",
    Up = Blur "fs_up",
    Line = Blur "fs_line",
    Radial = Blur "fs_radial",
    Bright = Blur "fs_bright",
    Glow = Blur "fs_glow",
    ShadowSrc = Blur "fs_shadow_src",
    Shadow = Blur "fs_shadow",
    Usm = Blur "fs_usm",
    Sharpen = Blur "fs_sharpen",
    Grain = Stylize "fs_grain",
    Mosaic = Stylize "fs_mosaic",
    Posterize = Stylize "fs_posterize",
    Invert = Stylize "fs_invert",
    Affine = Distort "fs_affine",
    Mirror = Distort "fs_mirror",
    Lens = Distort "fs_lens",
    ChromaKey = Key "fs_ckey",
    Choke = Key "fs_choke",
    LumaKey = Key "fs_lkey",
    Cross = Trans "fs_cross",
    Dip = Trans "fs_dip",
    Additive = Trans "fs_additive",
    Film = Trans "fs_film",
    Wipe = Trans "fs_wipe",
    Clock = Trans "fs_clock",
    Iris = Trans "fs_iris",
    Push = Trans "fs_push",
    Whip = Trans "fs_whip",
    ZoomT = Trans "fs_zoom",
    LumaFade = Trans "fs_luma",
    Solid = Gen "fs_solid",
    LinGrad = Gen "fs_lgrad",
    RadGrad = Gen "fs_rgrad",
    Bars = Gen "fs_bars",
    Noise = Gen "fs_noise",
    Checker = Gen "fs_checker",
    Countdown = Gen "fs_countdown",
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
    /// Per-draw GPU timestamps, off unless `profile_start` turned them on.
    profiling: AtomicBool,
    profiler: Mutex<Option<Profiler>>,
}

const PROFILE_DRAWS: u32 = 128;

struct Profiler {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    names: Vec<&'static str>,
}

/// One Kit per device, shared by the effect, transition and generator passes.
pub(crate) fn kit(gpu: &Gpu) -> Arc<Kit> {
    static KITS: Mutex<Vec<Weak<Kit>>> = Mutex::new(Vec::new());
    let mut kits = KITS.lock().unwrap_or_else(|e| e.into_inner());
    kits.retain(|k| k.strong_count() > 0);
    // wgpu compares devices by id only, and ids restart in every Instance, so two GPUs from two
    // `razor_gpu::open` calls compare equal. The adapter info Arc is made once per open and shared by
    // every clone of that Gpu, so it tells the devices apart.
    if let Some(k) = kits.iter().filter_map(|k| k.upgrade()).find(|k| same_device(&k.gpu, gpu)) {
        return k;
    }
    let k = Arc::new(Kit::new(gpu));
    kits.push(Arc::downgrade(&k));
    k
}

fn same_device(a: &Gpu, b: &Gpu) -> bool {
    Arc::ptr_eq(&a.adapter_info, &b.adapter_info) && a.device == b.device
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
            label: Some("razor-fx"),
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
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipe_layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("razor-fx"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let ring = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("razor-fx uniforms"),
            size: SLOT * SLOTS,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = |mode: wgpu::AddressMode| {
            d.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("razor-fx"),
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
        let empty = Frame::new(gpu, 1, 1, "razor-fx empty");
        // Textures start zeroed, but say so explicitly so the stand-in is transparent on every backend.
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
            profiling: AtomicBool::new(false),
            profiler: Mutex::new(None),
        }
    }

    fn module(&self, m: Module) -> &wgpu::ShaderModule {
        self.modules[m as usize].get_or_init(|| {
            self.gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("razor-fx"),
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
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(p.entry()),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: FRAME_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    }

    /// Compile every pipeline now (call from a background thread at startup so the first use
    /// of an effect doesn't hitch).
    pub(crate) fn warm_up(&self) {
        for &p in Prog::ALL {
            self.pipeline(p);
        }
    }

    /// Full-screen draw of `prog` into `target`, reading `a` and `b`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw(&self, enc: &mut wgpu::CommandEncoder, prog: Prog, target: &Frame, a: &Frame, b: &Frame, samp: Samp, params: &[[f32; 4]]) {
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
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.ring,
                        offset: slot * SLOT,
                        size: wgpu::BufferSize::new(SLOT),
                    }),
                },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&a.view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&b.view) },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(match samp {
                        Samp::Linear => &self.linear,
                        Samp::Mirror => &self.mirror,
                    }),
                },
            ],
        });
        let timed = if self.profiling.load(Ordering::Relaxed) { self.profile_slot(prog) } else { None };
        if let Some(i) = timed {
            if let Some(p) = self.profiler.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                enc.write_timestamp(&p.set, 2 * i);
            }
        }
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
        drop(rp);
        if let Some(i) = timed {
            if let Some(p) = self.profiler.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                enc.write_timestamp(&p.set, 2 * i + 1);
            }
        }
    }

    fn profile_slot(&self, prog: Prog) -> Option<u32> {
        let mut g = self.profiler.lock().unwrap_or_else(|e| e.into_inner());
        let p = g.as_mut()?;
        if p.names.len() as u32 >= PROFILE_DRAWS {
            return None;
        }
        p.names.push(prog.entry());
        Some(p.names.len() as u32 - 1)
    }

    /// Start timing every draw. Needs TIMESTAMP_QUERY and TIMESTAMP_QUERY_INSIDE_ENCODERS on
    /// the device; returns false (and does nothing) without them.
    pub(crate) fn profile_start(&self) -> bool {
        let need = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
        if !self.gpu.device.features().contains(need) {
            return false;
        }
        let d = &self.gpu.device;
        let size = PROFILE_DRAWS as u64 * 16;
        *self.profiler.lock().unwrap_or_else(|e| e.into_inner()) = Some(Profiler {
            set: d.create_query_set(&wgpu::QuerySetDescriptor { label: Some("razor-fx profile"), ty: wgpu::QueryType::Timestamp, count: PROFILE_DRAWS * 2 }),
            resolve: d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("razor-fx profile resolve"),
                size,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            read: d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("razor-fx profile read"),
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            names: Vec::new(),
        });
        self.profiling.store(true, Ordering::Relaxed);
        true
    }

    /// Stop timing and record the resolve of every timed draw into `enc` (submit it, then call
    /// `profile_finish`).
    pub(crate) fn profile_resolve(&self, enc: &mut wgpu::CommandEncoder) {
        self.profiling.store(false, Ordering::Relaxed);
        if let Some(p) = self.profiler.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let n = p.names.len() as u32;
            if n > 0 {
                enc.resolve_query_set(&p.set, 0..2 * n, &p.resolve, 0);
                enc.copy_buffer_to_buffer(&p.resolve, 0, &p.read, 0, n as u64 * 16);
            }
        }
    }

    /// Blocking: wait for the GPU and return each timed draw's GPU milliseconds, in order.
    pub(crate) fn profile_finish(&self) -> Vec<(&'static str, f64)> {
        let Some(p) = self.profiler.lock().unwrap_or_else(|e| e.into_inner()).take() else { return Vec::new() };
        let n = p.names.len();
        if n == 0 {
            return Vec::new();
        }
        p.read.map_async(wgpu::MapMode::Read, .., |_| {});
        let _ = self.gpu.device.poll(wgpu::PollType::wait_indefinitely());
        let Ok(v) = p.read.get_mapped_range(..) else { return Vec::new() };
        let period = self.gpu.queue.get_timestamp_period() as f64;
        let ts = |i: usize| u64::from_le_bytes(v[i * 8..i * 8 + 8].try_into().unwrap());
        let out = (0..n).map(|i| (p.names[i], ts(2 * i + 1).saturating_sub(ts(2 * i)) as f64 * period / 1.0e6)).collect();
        drop(v);
        p.read.unmap();
        out
    }

    /// Plain copy (an effect at zero strength).
    pub(crate) fn copy(&self, enc: &mut wgpu::CommandEncoder, src: &Frame, dst: &Frame) {
        let w = src.width.min(dst.width);
        let h = src.height.min(dst.height);
        enc.copy_texture_to_texture(
            src.texture.as_image_copy(),
            dst.texture.as_image_copy(),
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }
}

/// Premultiply a straight sRGB color for a shader.
pub(crate) fn premul(c: razor_core::Rgba) -> [f32; 4] {
    [c.r * c.a, c.g * c.a, c.b * c.a, c.a]
}

pub(crate) fn straight(c: razor_core::Rgba) -> [f32; 4] {
    [c.r, c.g, c.b, c.a]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two GPUs opened separately (say the preview and an export) must not share a Kit: their
    /// device ids collide, and a pipeline from one device panics on the other.
    #[test]
    fn separate_gpus_get_separate_kits() {
        let (Ok(a), Ok(b)) = (razor_gpu::open(None), razor_gpu::open(None)) else {
            eprintln!("no GPU, skipping");
            return;
        };
        let ka = kit(&a);
        let kb = kit(&b);
        assert!(!Arc::ptr_eq(&ka, &kb), "two devices got the same Kit");
        assert!(Arc::ptr_eq(&ka, &kit(&a.clone())), "a clone of the same Gpu should reuse its Kit");
        assert!(Arc::ptr_eq(&kb, &kit(&b)));
    }
}
