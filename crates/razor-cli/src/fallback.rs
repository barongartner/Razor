//! The renderer razor-cli uses until razor-render is linked: the sequence background plus
//! full-frame Color Matte generators (`razor.gen.solid`) with opacity, normal blend. That is
//! enough to prove project load, frame graph, GPU blend and readback end to end on the helper.
//!
//! Anything else in the frame (media, titles, shapes, transforms that move the matte, other
//! effects, masks, transitions, captions) is refused with a list of what it couldn't draw.
//! It never draws a frame that would differ from the real compositor.

use crate::error::{CliError, CliResult};
use crate::frame::{FrameTex, FRAME_FORMAT};
use crate::gpu::GpuCtx;
use razor_core::{FrameGraph, Layer, LayerSource, ResolvedEffect, Rgba};
use std::num::NonZeroU64;

/// Most matte layers one frame can stack.
pub const MAX_LAYERS: usize = 256;

/// What the fallback draws: clear to `clear`, then each premultiplied color over it.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub clear: [f32; 4],
    pub layers: Vec<[f32; 4]>,
}

pub fn premultiply(c: Rgba, opacity: f64) -> [f32; 4] {
    let a = (c.a as f64 * opacity).clamp(0.0, 1.0) as f32;
    [c.r * a, c.g * a, c.b * a, a]
}

/// Source-over of premultiplied colors, the same math as the GPU blend state. For tests.
pub fn over(dst: [f32; 4], src: [f32; 4]) -> [f32; 4] {
    let k = 1.0 - src[3];
    [src[0] + dst[0] * k, src[1] + dst[1] * k, src[2] + dst[2] * k, src[3] + dst[3] * k]
}

fn param(e: &ResolvedEffect, name: &str, default: f64) -> f64 {
    e.params.get(name).map(|v| v.f()).unwrap_or(default)
}

fn vec2(e: &ResolvedEffect, name: &str, default: [f64; 2]) -> [f64; 2] {
    e.params.get(name).map(|v| v.as_vec2()).unwrap_or(default)
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// True when the transform leaves a full-frame layer exactly where it is.
fn transform_is_identity(e: &ResolvedEffect) -> bool {
    let pos = vec2(e, "position", [0.5, 0.5]);
    let anchor = vec2(e, "anchor", [0.5, 0.5]);
    let rot = param(e, "rotation", 0.0).rem_euclid(360.0);
    near(pos[0], 0.5)
        && near(pos[1], 0.5)
        && near(anchor[0], 0.5)
        && near(anchor[1], 0.5)
        && ["scale", "scale_x", "scale_y"].iter().all(|k| near(param(e, k, 100.0), 100.0))
        && (near(rot, 0.0) || near(rot, 360.0))
        && ["crop_left", "crop_top", "crop_right", "crop_bottom"].iter().all(|k| near(param(e, k, 0.0), 0.0))
}

fn source_name(s: &LayerSource) -> &'static str {
    match s {
        LayerSource::Media { .. } => "media clip",
        LayerSource::Nested { .. } => "nested sequence",
        LayerSource::Title { .. } => "title",
        LayerSource::Shape { .. } => "shape",
        LayerSource::Generator { .. } => "generator",
        LayerSource::Adjustment => "adjustment layer",
        LayerSource::Transition { .. } => "transition",
    }
}

fn plan_layer(l: &Layer, why: &mut Vec<String>) -> Option<[f32; 4]> {
    let color = match &l.source {
        LayerSource::Generator { effect } if effect.kind == "razor.gen.solid" => effect.color("color"),
        LayerSource::Generator { effect } => {
            why.push(format!("generator {} on {}", effect.kind, l.item));
            return None;
        }
        other => {
            why.push(format!("{} {}", source_name(other), l.item));
            return None;
        }
    };
    let mut opacity = 1.0;
    let mut ok = true;
    for e in &l.effects {
        if e.mask.is_some() {
            why.push(format!("masked {} on {}", e.kind, l.item));
            ok = false;
            continue;
        }
        match e.kind.as_str() {
            "razor.transform" => {
                if !transform_is_identity(e) {
                    why.push(format!("moved, scaled, rotated or cropped matte {}", l.item));
                    ok = false;
                }
            }
            "razor.opacity" => {
                let blend = e.s("blend");
                if !(blend.is_empty() || blend == "normal") {
                    why.push(format!("blend mode {blend} on {}", l.item));
                    ok = false;
                }
                opacity = (param(e, "opacity", 100.0) / 100.0).clamp(0.0, 1.0);
            }
            k => {
                why.push(format!("effect {k} on {}", l.item));
                ok = false;
            }
        }
    }
    ok.then(|| premultiply(color, opacity))
}

/// Fill `out` with the draw list for `graph`, reusing its storage. Reasons the fallback can't
/// draw the frame go to `why` (empty means `out` is good).
pub fn plan_into(graph: &FrameGraph, out: &mut Plan, why: &mut Vec<String>) {
    why.clear();
    out.layers.clear();
    out.clear = premultiply(graph.background, 1.0);
    for l in &graph.layers {
        if let Some(c) = plan_layer(l, why) {
            out.layers.push(c);
        }
    }
    if !graph.captions.is_empty() {
        why.push(format!("{} burned-in caption track(s)", graph.captions.len()));
    }
    if out.layers.len() > MAX_LAYERS {
        why.push(format!("{} layers (max {MAX_LAYERS})", out.layers.len()));
    }
}

/// Pure: the draw list for `graph`, or every reason the fallback can't draw it.
pub fn plan(graph: &FrameGraph) -> Result<Plan, Vec<String>> {
    let mut p = Plan { clear: [0.0; 4], layers: Vec::with_capacity(graph.layers.len()) };
    let mut why = Vec::new();
    plan_into(graph, &mut p, &mut why);
    if why.is_empty() { Ok(p) } else { Err(why) }
}

/// The final color of a plan, computed on the CPU. For tests and for checking GPU output.
pub fn expected(p: &Plan) -> [f32; 4] {
    p.layers.iter().fold(p.clear, |d, s| over(d, *s))
}

const SHADER: &str = r#"
@group(0) @binding(0) var<uniform> color: vec4<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let x = f32((vi << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(vi & 2u) * 2.0 - 1.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

@fragment
fn fs() -> @location(0) vec4<f32> {
    return color;
}
"#;

pub struct FallbackRenderer {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    uniforms: wgpu::Buffer,
    stride: u64,
    scratch: Vec<u8>,
    plan: Plan,
    why: Vec<String>,
}

impl FallbackRenderer {
    pub fn new(gpu: &GpuCtx) -> FallbackRenderer {
        let d = &gpu.device;
        let stride = (gpu.limits.min_uniform_buffer_offset_alignment as u64).max(16);
        let module = d.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fallback matte"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let bgl = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fallback matte"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: NonZeroU64::new(16),
                },
                count: None,
            }],
        });
        let layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("fallback matte"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fallback matte"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: FRAME_FORMAT,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let uniforms = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fallback matte colors"),
            size: stride * MAX_LAYERS as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fallback matte"),
            layout: &bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &uniforms, offset: 0, size: NonZeroU64::new(16) }),
            }],
        });
        FallbackRenderer {
            pipeline,
            bind_group,
            uniforms,
            stride,
            scratch: vec![0; (stride as usize) * MAX_LAYERS],
            plan: Plan { clear: [0.0; 4], layers: Vec::with_capacity(MAX_LAYERS) },
            why: Vec::new(),
        }
    }

    /// Draw `graph` into `target` and submit. Doesn't wait for the GPU.
    pub fn render(&mut self, gpu: &GpuCtx, graph: &FrameGraph, target: &FrameTex) -> CliResult<()> {
        plan_into(graph, &mut self.plan, &mut self.why);
        if !self.why.is_empty() {
            return Err(CliError::Unsupported(std::mem::take(&mut self.why)));
        }
        let plan = &self.plan;
        let n = plan.layers.len();
        for (i, c) in plan.layers.iter().enumerate() {
            let at = i * self.stride as usize;
            self.scratch[at..at + 16].copy_from_slice(bytemuck::cast_slice(c));
        }
        if n > 0 {
            gpu.queue.write_buffer(&self.uniforms, 0, &self.scratch[..n * self.stride as usize]);
        }
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("fallback frame") });
        {
            let [r, g, b, a] = plan.clear.map(|v| v as f64);
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("fallback frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            for i in 0..n {
                pass.set_bind_group(0, &self.bind_group, &[(i as u64 * self.stride) as u32]);
                pass.draw(0..3, 0..1);
            }
        }
        gpu.queue.submit([enc.finish()]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::demo_project;
    use razor_core::{resolve_frame, Time, Value};

    fn at(secs: f64) -> FrameGraph {
        let p = demo_project();
        resolve_frame(&p, p.active_sequence.unwrap(), Time::from_secs(secs)).unwrap()
    }

    fn to8(c: [f32; 4]) -> [u8; 4] {
        c.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
    }

    #[test]
    fn demo_frames_plan_and_blend() {
        // Background only.
        let p = plan(&at(7.0)).unwrap();
        assert!(p.layers.is_empty());
        assert_eq!(to8(expected(&p)), [0x14, 0x21, 0x3d, 255]);
        // Red matte alone.
        let p = plan(&at(1.0)).unwrap();
        assert_eq!(p.layers.len(), 1);
        assert_eq!(to8(expected(&p)), [0xd6, 0x28, 0x28, 255]);
        // Yellow #fcbe48 at 50% over red #d62828: (252+214)/2, (190+40)/2, (72+40)/2.
        let p = plan(&at(3.0)).unwrap();
        assert_eq!(p.layers.len(), 2);
        assert_eq!(to8(expected(&p)), [233, 115, 56, 255]);
    }

    #[test]
    fn refuses_what_it_cant_draw() {
        let mut g = at(3.0);
        let top = g.layers.last_mut().unwrap();
        let tr = top.effects.iter_mut().find(|e| e.kind == "razor.transform").unwrap();
        tr.params.insert("scale".into(), Value::Float(50.0));
        let why = plan(&g).unwrap_err();
        assert_eq!(why.len(), 1);
        assert!(why[0].contains("moved, scaled"), "{why:?}");

        let mut g = at(3.0);
        let op = g.layers[0].effects.iter_mut().find(|e| e.kind == "razor.opacity").unwrap();
        op.params.insert("blend".into(), Value::Choice("screen".into()));
        g.layers[1].source = LayerSource::Adjustment;
        let why = plan(&g).unwrap_err();
        assert_eq!(why.len(), 2, "{why:?}");
        assert!(why.iter().any(|w| w.contains("blend mode screen")));
        assert!(why.iter().any(|w| w.contains("adjustment layer")));
    }

    #[test]
    fn rotation_by_full_turns_is_still_identity() {
        let mut g = at(1.0);
        let tr = g.layers[0].effects.iter_mut().find(|e| e.kind == "razor.transform").unwrap();
        tr.params.insert("rotation".into(), Value::Float(720.0));
        assert!(plan(&g).is_ok());
    }
}
