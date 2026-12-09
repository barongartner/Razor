//! Video scopes on the GPU: luma waveform, RGB parade, vectorscope (with the skin tone line and
//! 75% / 100% targets) and histogram (R, G, B and luma).
//!
//! Each scope is two steps: a compute pass where every sampled pixel bumps a counter with an
//! atomic add, then a fullscreen pass that turns the counts into an RGBA8 image with its
//! graticule. `encode` records both into the caller's encoder and returns the texture (nothing
//! waits on the GPU, so the UI can show it every frame); `compute` also reads the image back.
//!
//! Each kind keeps its own buffers, so all four can be encoded into one submission. Encoding the
//! same kind twice before a submit shows the second frame in both.

use crate::shared::COLOR_WGSL;
use crate::util::read_texture;
use razor_gpu::{Frame, Gpu, wgpu};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ScopeKind {
    Waveform,
    Parade,
    Vectorscope,
    Histogram,
}

impl ScopeKind {
    pub const ALL: [ScopeKind; 4] = [ScopeKind::Waveform, ScopeKind::Parade, ScopeKind::Vectorscope, ScopeKind::Histogram];

    pub fn name(self) -> &'static str {
        match self {
            ScopeKind::Waveform => "waveform",
            ScopeKind::Parade => "parade",
            ScopeKind::Vectorscope => "vectorscope",
            ScopeKind::Histogram => "histogram",
        }
    }
}

/// An RGBA8 scope image, rows top to bottom.
#[derive(Clone, Debug)]
pub struct ScopeImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Waveform and parade show this value range (a little room below black and above white).
pub const WAVE_LO: f32 = -0.04;
pub const WAVE_HI: f32 = 1.04;
/// Chroma at the vectorscope rim at zoom 1 (100% saturated primaries sit just inside it).
pub const VECTOR_RIM_CHROMA: f32 = 0.62;
/// Frames with more pixels than this are sampled on a coarser grid (720p is sampled fully).
const MAX_SAMPLES: f64 = 1280.0 * 720.0;

/// Sample step (x, y) for a scope of a `w` x `h` frame. Sized by pixel count, so a portrait
/// 1080x1920 frame costs what the same frame does in landscape (it was sampled fully before,
/// four times the atomics). Waveform and parade keep at least one sampled frame column per
/// output column (`bins`), so no column is left empty.
pub(crate) fn sample_steps(w: u32, h: u32, kind: ScopeKind, out_w: u32) -> (u32, u32) {
    let step = ((w as f64 * h as f64 / MAX_SAMPLES).sqrt().ceil() as u32).max(1);
    let bins = match kind {
        ScopeKind::Waveform => out_w,
        ScopeKind::Parade => out_w / 3,
        _ => 0,
    };
    let sx = if bins > 0 { step.min((w / bins).max(1)) } else { step };
    (sx, step)
}

struct Slot {
    w: u32,
    h: u32,
    counts: wgpu::Buffer,
    uniform: wgpu::Buffer,
    target: wgpu::Texture,
    view: wgpu::TextureView,
}

pub struct Scopes {
    gpu: Gpu,
    accum_layout: wgpu::BindGroupLayout,
    render_layout: wgpu::BindGroupLayout,
    wave: wgpu::ComputePipeline,
    parade: wgpu::ComputePipeline,
    vector: wgpu::ComputePipeline,
    hist: wgpu::ComputePipeline,
    hist_max: wgpu::ComputePipeline,
    render: wgpu::RenderPipeline,
    slots: [Option<Slot>; 4],
    /// Vectorscope magnification: 1 shows full saturation, 2 zooms in on subtle footage.
    pub vector_zoom: f32,
}

impl Scopes {
    pub fn new(gpu: &Gpu) -> Scopes {
        let d = &gpu.device;
        let accum_mod = d.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("razor-color scope accumulate"),
            source: wgpu::ShaderSource::Wgsl(format!("{COLOR_WGSL}\n{}", include_str!("shaders/scope_accum.wgsl")).into()),
        });
        let render_mod = d.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("razor-color scope render"),
            source: wgpu::ShaderSource::Wgsl(format!("{COLOR_WGSL}\n{}", include_str!("shaders/scope_render.wgsl")).into()),
        });
        let uniform_entry = |binding, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let cs = wgpu::ShaderStages::COMPUTE;
        let accum_layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("razor-color scope accumulate"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: cs,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: cs,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: false }, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                uniform_entry(2, cs),
            ],
        });
        let fs = wgpu::ShaderStages::FRAGMENT;
        let render_layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("razor-color scope render"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: fs,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                uniform_entry(1, fs),
            ],
        });
        let apl = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("razor-color scope accumulate"),
            bind_group_layouts: &[Some(&accum_layout)],
            immediate_size: 0,
        });
        let compute = |entry: &str| {
            d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("razor-color scope accumulate"),
                layout: Some(&apl),
                module: &accum_mod,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let rpl = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("razor-color scope render"),
            bind_group_layouts: &[Some(&render_layout)],
            immediate_size: 0,
        });
        let render = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("razor-color scope render"),
            layout: Some(&rpl),
            vertex: wgpu::VertexState { module: &render_mod, entry_point: Some("vs_main"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &render_mod,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: wgpu::TextureFormat::Rgba8Unorm, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Scopes {
            gpu: gpu.clone(),
            wave: compute("cs_wave"),
            parade: compute("cs_parade"),
            vector: compute("cs_vector"),
            hist: compute("cs_hist"),
            hist_max: compute("cs_hist_max"),
            accum_layout,
            render_layout,
            render,
            slots: [None, None, None, None],
            vector_zoom: 1.0,
        }
    }

    fn slot<'a>(slots: &'a mut [Option<Slot>; 4], gpu: &Gpu, kind: ScopeKind, w: u32, h: u32) -> &'a Slot {
        let i = kind as usize;
        let fits = matches!(&slots[i], Some(s) if s.w == w && s.h == h);
        if !fits {
            let d = &gpu.device;
            let counts = d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("razor-color scope counts"),
                size: ((w as u64 * h as u64).max(1025) + 1) * 4,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let uniform = d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("razor-color scope uniform"),
                size: 48,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let target = d.create_texture(&wgpu::TextureDescriptor {
                label: Some("razor-color scope"),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = target.create_view(&wgpu::TextureViewDescriptor::default());
            slots[i] = Some(Slot { w, h, counts, uniform, target, view });
        }
        slots[i].as_ref().unwrap()
    }

    /// Records the scope of `frame` into `encoder`. Returns the RGBA8 image's view (out_w x
    /// out_h), ready once the encoder is submitted.
    pub fn encode(&mut self, encoder: &mut wgpu::CommandEncoder, frame: &Frame, kind: ScopeKind, out_w: u32, out_h: u32) -> &wgpu::TextureView {
        let (out_w, out_h) = (out_w.max(16), out_h.max(16));
        let (step_x, step_y) = sample_steps(frame.width, frame.height, kind, out_w);
        let (sx, sy) = (frame.width.div_ceil(step_x), frame.height.div_ceil(step_y));
        let samples = (sx as f32) * (sy as f32);
        let size = out_w.min(out_h) as f32;
        let vscale = size * 0.47 / VECTOR_RIM_CHROMA * self.vector_zoom;
        let intensity = match kind {
            // Exponential falloff tuned so a column spread evenly over a third of the height
            // reads mid-gray, and a flat area saturates.
            ScopeKind::Waveform => 0.75 * out_h as f32 / (samples / out_w as f32),
            ScopeKind::Parade => 0.75 * out_h as f32 / (samples / (out_w / 3).max(1) as f32),
            // Log scale reference: the count that reads full white.
            ScopeKind::Vectorscope => (samples / (out_w as f32 * out_h as f32) * 40.0).max(4.0),
            ScopeKind::Histogram => 0.0,
        };
        let u: [f32; 12] = [
            frame.width as f32,
            frame.height as f32,
            out_w as f32,
            out_h as f32,
            step_x as f32,
            intensity,
            kind as u32 as f32,
            vscale,
            WAVE_LO,
            WAVE_HI,
            step_y as f32,
            0.0,
        ];
        let gpu = &self.gpu;
        let slot = Self::slot(&mut self.slots, gpu, kind, out_w, out_h);
        let (wave, parade, vector, hist, hist_max) = (&self.wave, &self.parade, &self.vector, &self.hist, &self.hist_max);
        let (accum_layout, render_layout, render) = (&self.accum_layout, &self.render_layout, &self.render);
        gpu.queue.write_buffer(&slot.uniform, 0, bytemuck::cast_slice(&u));
        encoder.clear_buffer(&slot.counts, 0, None);
        let abg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("razor-color scope accumulate"),
            layout: accum_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&frame.view) },
                wgpu::BindGroupEntry { binding: 1, resource: slot.counts.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: slot.uniform.as_entire_binding() },
            ],
        });
        {
            let mut cp = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("razor-color scope"), timestamp_writes: None });
            cp.set_pipeline(match kind {
                ScopeKind::Waveform => wave,
                ScopeKind::Parade => parade,
                ScopeKind::Vectorscope => vector,
                ScopeKind::Histogram => hist,
            });
            cp.set_bind_group(0, &abg, &[]);
            cp.dispatch_workgroups(sx.div_ceil(16), sy.div_ceil(16), 1);
        }
        if kind == ScopeKind::Histogram {
            let mut cp = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("razor-color scope max"), timestamp_writes: None });
            cp.set_pipeline(hist_max);
            cp.set_bind_group(0, &abg, &[]);
            cp.dispatch_workgroups(1, 1, 1);
        }
        let rbg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("razor-color scope render"),
            layout: render_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: slot.counts.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: slot.uniform.as_entire_binding() },
            ],
        });
        {
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("razor-color scope render"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &slot.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(render);
            rp.set_bind_group(0, &rbg, &[]);
            rp.draw(0..3, 0..1);
        }
        &slot.view
    }

    /// The texture behind the last `encode` of `kind`.
    pub fn texture(&self, kind: ScopeKind) -> Option<&wgpu::Texture> {
        self.slots[kind as usize].as_ref().map(|s| &s.target)
    }

    /// Draws the scope and reads it back (blocks until the GPU is done).
    pub fn compute(&mut self, gpu: &Gpu, frame: &Frame, kind: ScopeKind, out_w: u32, out_h: u32) -> ScopeImage {
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("razor-color scope") });
        self.encode(&mut enc, frame, kind, out_w, out_h);
        gpu.queue.submit([enc.finish()]);
        let slot = self.slots[kind as usize].as_ref().unwrap();
        let pixels = read_texture(gpu, &slot.target, slot.w, slot.h, 4);
        ScopeImage { width: slot.w, height: slot.h, pixels }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampling_follows_pixel_count_and_fills_every_column() {
        // Landscape steps are what they were (width / 1280, rounded up).
        assert_eq!(sample_steps(1920, 1080, ScopeKind::Vectorscope, 512), (2, 2));
        assert_eq!(sample_steps(3840, 2160, ScopeKind::Histogram, 512), (3, 3));
        assert_eq!(sample_steps(1280, 720, ScopeKind::Waveform, 512), (1, 1));
        // Portrait gets the same budget as landscape.
        assert_eq!(sample_steps(1080, 1920, ScopeKind::Vectorscope, 512), (2, 2));
        // A waveform wider than the sampled columns keeps every frame column.
        for (w, h, out) in [(1080, 1920, 600), (1920, 1080, 1024), (1080, 1920, 512)] {
            let (sx, _) = sample_steps(w, h, ScopeKind::Waveform, out);
            assert!(w.div_ceil(sx) >= out, "{w}x{h} into {out}: step {sx}");
            let (sx, _) = sample_steps(w, h, ScopeKind::Parade, out);
            assert!(w.div_ceil(sx) >= out / 3, "{w}x{h} parade into {out}: step {sx}");
        }
    }
}
