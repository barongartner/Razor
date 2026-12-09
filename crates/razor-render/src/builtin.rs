//! Fallback passes the compositor ships with, so it renders before razor-fx lands: the solid
//! color generator and the cross dissolve. razor-fx registrations replace these.

use razor_core::{ResolvedEffect, Value};
use razor_gpu::{wgpu, Frame, GeneratorPass, Gpu, PassCtx, TransitionPass, FRAME_FORMAT};
use std::collections::BTreeMap;

pub(crate) struct Builtin {
    ubo: wgpu::BindGroupLayout,
    tex: wgpu::BindGroupLayout,
    solid: wgpu::RenderPipeline,
    dissolve: wgpu::RenderPipeline,
    pub readback: wgpu::RenderPipeline,
    pub luma: wgpu::RenderPipeline,
    pub chroma: wgpu::RenderPipeline,
    dummy: Frame,
}

fn layouts(gpu: &Gpu) -> (wgpu::BindGroupLayout, wgpu::BindGroupLayout) {
    let ubo = gpu.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("razor builtin ubo"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: wgpu::BufferSize::new(16) },
            count: None,
        }],
    });
    let t = |b| wgpu::BindGroupLayoutEntry {
        binding: b,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let tex = gpu.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("razor builtin tex"), entries: &[t(0), t(1)] });
    (ubo, tex)
}

impl Builtin {
    pub fn new(gpu: &Gpu) -> Builtin {
        let (ubo, tex) = layouts(gpu);
        let module = crate::gfx::shader(gpu, "razor builtin", include_str!("shaders/builtin.wgsl"));
        let mk = |fs: &str, layouts: &[&wgpu::BindGroupLayout], format| {
            crate::gfx::pipeline(gpu, crate::gfx::PipeDesc { label: fs, module: &module, vs: "vs", fs, layouts, format, blend: None, strip: false })
        };
        let solid = mk("fs_solid", &[&ubo], FRAME_FORMAT);
        let dissolve = mk("fs_dissolve", &[&ubo, &tex], FRAME_FORMAT);
        let readback = mk("fs_readback", &[&ubo, &tex], wgpu::TextureFormat::Rgba8Unorm);
        let luma = mk("fs_luma", &[&ubo, &tex], wgpu::TextureFormat::R8Unorm);
        let chroma = mk("fs_chroma", &[&ubo, &tex], wgpu::TextureFormat::Rg8Unorm);
        let dummy = Frame::new(gpu, 1, 1, "razor dummy frame");
        Builtin { ubo, tex, solid, dissolve, readback, luma, chroma, dummy }
    }

    pub fn ubo_group(&self, gpu: &Gpu, slice: &razor_gpu::UniformSlice) -> wgpu::BindGroup {
        gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.ubo,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: slice.as_binding() }],
        })
    }

    pub fn tex_group(&self, gpu: &Gpu, a: &wgpu::TextureView, b: &wgpu::TextureView) -> wgpu::BindGroup {
        gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.tex,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(a) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(b) },
            ],
        })
    }

    pub fn dummy_view(&self) -> &wgpu::TextureView {
        &self.dummy.view
    }
}

/// `razor.gen.solid`: fills the frame with `color`.
pub struct SolidGenerator {
    b: std::sync::Arc<Builtin>,
}

/// Cross dissolve (`razor.transition.cross_dissolve`).
pub struct CrossDissolve {
    b: std::sync::Arc<Builtin>,
}

pub(crate) fn fallbacks(b: std::sync::Arc<Builtin>) -> (SolidGenerator, CrossDissolve) {
    (SolidGenerator { b: b.clone() }, CrossDissolve { b })
}

impl GeneratorPass for SolidGenerator {
    fn kinds(&self) -> &'static [&'static str] {
        &["razor.gen.solid"]
    }
    fn apply(&self, ctx: &mut PassCtx, effect: &ResolvedEffect, output: &Frame) -> anyhow::Result<()> {
        let c = effect.color("color");
        let v = [c.r * c.a, c.g * c.a, c.b * c.a, c.a];
        let slice = ctx.pool.uniform(ctx.gpu, bytemuck::cast_slice(&v));
        let ubo = self.b.ubo_group(ctx.gpu, &slice);
        let mut rp = crate::gfx::begin(ctx.encoder, &output.view, None);
        rp.set_pipeline(&self.b.solid);
        rp.set_bind_group(0, &ubo, &[]);
        rp.draw(0..3, 0..1);
        Ok(())
    }
}

impl TransitionPass for CrossDissolve {
    fn kinds(&self) -> &'static [&'static str] {
        &["razor.transition.cross_dissolve"]
    }
    fn apply(
        &self,
        ctx: &mut PassCtx,
        _kind: &str,
        _params: &BTreeMap<String, Value>,
        progress: f32,
        from: Option<&Frame>,
        to: Option<&Frame>,
        output: &Frame,
    ) -> anyhow::Result<()> {
        let v = [progress.clamp(0.0, 1.0), from.is_some() as u32 as f32, to.is_some() as u32 as f32, 0.0];
        let slice = ctx.pool.uniform(ctx.gpu, bytemuck::cast_slice(&v));
        let ubo = self.b.ubo_group(ctx.gpu, &slice);
        let d = self.b.dummy_view();
        let tex = self.b.tex_group(ctx.gpu, from.map(|f| &f.view).unwrap_or(d), to.map(|f| &f.view).unwrap_or(d));
        let mut rp = crate::gfx::begin(ctx.encoder, &output.view, None);
        rp.set_pipeline(&self.b.dissolve);
        rp.set_bind_group(0, &ubo, &[]);
        rp.set_bind_group(1, &tex, &[]);
        rp.draw(0..3, 0..1);
        Ok(())
    }
}
