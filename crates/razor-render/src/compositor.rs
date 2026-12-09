//! The compositor: one `FrameGraph` in, one frame out.
//!
//! Per layer, bottom first:
//! - The source (media frame, nested sequence, title, shape, generator, the composite below for
//!   adjustment layers, or a transition of two layers) becomes a texture plus where it sits in
//!   the item frame.
//! - Without effects, one quad draws it straight onto the frame through the intrinsic
//!   transform, crop, flip, opacity and blend mode.
//! - With effects, it is first drawn into an item-space texture (frame-sized, `fit` applied, no
//!   other transform), the effect stack runs there (each effect's mask mixes its output over
//!   its input), and the result is drawn onto the frame through the transform. Effects that
//!   size in pixels get `PassCtx::scale` so previews match exports.
//! - Captions go on last.

use crate::builtin::{self, Builtin};
use crate::geom::{self, fit_size, item_affine, Xf};
use crate::gfx::{self, BindCache, ScratchPool, Slot, UniformRing, PREMUL_OVER};
use crate::text::{self, Reveal, TextEngine, TextReq};
use razor_core::registry;
use razor_core::*;
use razor_gpu::{wgpu, Frame, GeneratorPass, Gpu, PassCtx, TexturePool, TransitionPass, VideoPass, FRAME_FORMAT};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

/// Gives the compositor its decoded frames.
pub trait FrameSources {
    /// The upright, premultiplied `FRAME_FORMAT` frame of `media` showing at source time `time`.
    /// None when it isn't decoded yet or the file is offline (the layer is skipped).
    fn frame(&self, media: MediaId, time: Time) -> Option<&Frame>;
    /// Upright size of the original file when `frame` hands out a proxy (Fit "none" and
    /// effects sized in source pixels need it). None means the frame's own size.
    fn native_size(&self, _media: MediaId) -> Option<(u32, u32)> {
        None
    }
    /// Matte for an AI mask (`MaskKind::Matte`): `path` is the matte folder
    /// (`<cache>\Mattes\<key>\`), `source_time` the layer's source time (0 = first video frame).
    /// Return the upright gray matte uploaded as a frame (`razor_segment::MatteSet::frame_at`);
    /// None outside the matte's range means nothing is masked.
    fn matte(&self, _path: &str, _source_time: Time) -> Option<&Frame> {
        None
    }
}

/// No media at all (titles, shapes and generators only).
pub struct NoSources;
impl FrameSources for NoSources {
    fn frame(&self, _: MediaId, _: Time) -> Option<&Frame> {
        None
    }
}

/// Media frames by id, ignoring time. Handy for tests, stills and the AI look tool.
#[derive(Default)]
pub struct StillSources {
    pub frames: HashMap<MediaId, Frame>,
}
impl FrameSources for StillSources {
    fn frame(&self, media: MediaId, _: Time) -> Option<&Frame> {
        self.frames.get(&media)
    }
}

pub(crate) const L_F1: u8 = 1;
pub(crate) const L_NF1: u8 = 2;
pub(crate) const L_F3: u8 = 3;

pub(crate) struct Layouts {
    pub ubo: wgpu::BindGroupLayout,
    pub f1: wgpu::BindGroupLayout,
    pub nf1: wgpu::BindGroupLayout,
    pub f3: wgpu::BindGroupLayout,
}

/// GPU state every pass shares.
pub(crate) struct Core {
    pub gpu: Gpu,
    pub ring: UniformRing,
    pub binds: BindCache,
    pub scratch: ScratchPool,
    pub pool: TexturePool,
    pub layouts: Layouts,
}

impl Core {
    pub fn bind(&mut self, id: u8, views: &[&wgpu::TextureView]) -> wgpu::BindGroup {
        let l = match id {
            L_F1 => &self.layouts.f1,
            L_NF1 => &self.layouts.nf1,
            _ => &self.layouts.f3,
        };
        self.binds.get(&self.gpu, id, l, views)
    }
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct LayerU {
    m0: [f32; 4],
    m1: [f32; 4],
    quad: [f32; 4],
    vis: [f32; 4],
    src_rect: [f32; 4],
    src_uv: [f32; 4],
    p: [f32; 4],
    p2: [f32; 4],
    bg: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct MaskU {
    info: [f32; 4],
    frame: [f32; 4],
    shapes: [[f32; 4]; 24],
    pts: [[f32; 4]; 64],
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct ShapeU {
    geo: [f32; 4],
    p: [f32; 4],
    fill: [f32; 4],
    stroke: [f32; 4],
    line: [f32; 4],
}

/// A texture and where it sits in its item frame.
#[derive(Clone)]
struct SrcDesc {
    view: wgpu::TextureView,
    tex: [u32; 2],
    /// Region of the texture shown (0..1).
    uv: [f64; 4],
    /// Item frame size in output pixels.
    frame: [f64; 2],
    /// Where the texture region sits in item coordinates.
    rect: [f64; 4],
}

#[derive(Clone, Copy)]
struct G<'a> {
    canvas: [f64; 2],
    /// Output pixels per sequence pixel.
    px: f64,
    /// Preview scale for passes.
    scale: f32,
    rate: Rate,
    sources: &'a dyn FrameSources,
    depth: u32,
}

/// What the last `render` did, for the perf overlay and tests.
#[derive(Clone, Debug, Default)]
pub struct RenderStats {
    /// CPU time spent recording and submitting, in milliseconds.
    pub cpu_ms: f64,
    pub layers: u32,
    pub draws: u32,
    pub effect_passes: u32,
    /// Text layers drawn from scratch (cache misses).
    pub text_misses: u32,
}

pub struct Renderer {
    core: Core,
    text: TextEngine,
    p_over: wgpu::RenderPipeline,
    p_over_bg: wgpu::RenderPipeline,
    /// The target that was just cleared and not drawn on yet, and its clear color.
    fresh: Option<wgpu::TextureView>,
    fresh_bg: [f32; 4],
    p_blend: wgpu::RenderPipeline,
    p_mask: wgpu::RenderPipeline,
    p_shape: wgpu::RenderPipeline,
    builtin: Arc<Builtin>,
    video: HashMap<&'static str, Arc<dyn VideoPass>>,
    transitions: HashMap<&'static str, Arc<dyn TransitionPass>>,
    generators: HashMap<&'static str, Arc<dyn GeneratorPass>>,
    warned: HashSet<String>,
    black: Frame,
    pub stats: RenderStats,
}

fn is_fx(e: &ResolvedEffect) -> bool {
    match registry::get(&e.kind) {
        Some(d) => d.kind == registry::EffectKind::Video && d.category != registry::Category::Intrinsic,
        None => !e.kind.starts_with("razor.audio."),
    }
}

/// `razor.opacity` blend mode names in the order layer.wgsl numbers them (registry order).
pub fn blend_modes() -> &'static [&'static str] {
    registry::get("razor.opacity").and_then(|d| d.param_desc("blend")).map(|p| p.choices).unwrap_or(&["normal"])
}

fn has_fx(l: &Layer) -> bool {
    l.effects.iter().any(is_fx)
}

/// Opacity (0..1) and blend mode index from `razor.opacity`.
fn opacity_of(l: &Layer) -> (f32, u32) {
    match l.effect("razor.opacity") {
        Some(e) => {
            let o = e.params.get("opacity").and_then(|v| v.as_f64()).unwrap_or(100.0) / 100.0;
            let b = e.s("blend");
            let i = blend_modes().iter().position(|m| *m == b).unwrap_or(0);
            (o.clamp(0.0, 1.0) as f32, i as u32)
        }
        None => (1.0, 0),
    }
}

fn clear_color(c: Rgba) -> wgpu::Color {
    let a = c.a as f64;
    wgpu::Color { r: c.r as f64 * a, g: c.g as f64 * a, b: c.b as f64 * a, a }
}

fn f4(v: [f64; 4]) -> [f32; 4] {
    [v[0] as f32, v[1] as f32, v[2] as f32, v[3] as f32]
}

impl Renderer {
    pub fn new(gpu: &Gpu) -> Renderer {
        let gpu = gpu.clone();
        let ubo = gfx::ubo_layout(&gpu);
        let layouts = Layouts {
            f1: gfx::texture_layout(&gpu, &[Slot::Float], "razor f1"),
            nf1: gfx::texture_layout(&gpu, &[Slot::FloatNf], "razor nf1"),
            f3: gfx::texture_layout(&gpu, &[Slot::Float, Slot::Float, Slot::Float], "razor f3"),
            ubo,
        };
        let ring = UniformRing::new(&gpu, &layouts.ubo);
        let binds = BindCache::new(&gpu);
        let module = gfx::shader(&gpu, "razor layer", include_str!("shaders/layer.wgsl"));
        let p_over = gfx::pipeline(
            &gpu,
            gfx::PipeDesc { label: "razor layer over", module: &module, vs: "vs", fs: "fs_over", layouts: &[&layouts.ubo, &layouts.f1], format: FRAME_FORMAT, blend: Some(PREMUL_OVER), strip: true },
        );
        let p_blend = gfx::pipeline(
            &gpu,
            gfx::PipeDesc { label: "razor layer blend", module: &module, vs: "vs", fs: "fs_blend", layouts: &[&layouts.ubo, &layouts.f1, &layouts.f1], format: FRAME_FORMAT, blend: None, strip: true },
        );
        let p_over_bg = gfx::pipeline(
            &gpu,
            gfx::PipeDesc { label: "razor layer over bg", module: &module, vs: "vs", fs: "fs_over_bg", layouts: &[&layouts.ubo, &layouts.f1], format: FRAME_FORMAT, blend: None, strip: true },
        );
        let mmod = gfx::shader(&gpu, "razor mask", include_str!("shaders/mask.wgsl"));
        let p_mask = gfx::pipeline(
            &gpu,
            gfx::PipeDesc { label: "razor mask", module: &mmod, vs: "vs", fs: "fs_mix", layouts: &[&layouts.ubo, &layouts.f3], format: FRAME_FORMAT, blend: None, strip: false },
        );
        let smod = gfx::shader(&gpu, "razor shape", include_str!("shaders/shape.wgsl"));
        let p_shape = gfx::pipeline(
            &gpu,
            gfx::PipeDesc { label: "razor shape", module: &smod, vs: "vs", fs: "fs", layouts: &[&layouts.ubo], format: FRAME_FORMAT, blend: None, strip: false },
        );
        let builtin = Arc::new(Builtin::new(&gpu));
        let black = Frame::new(&gpu, 1, 1, "razor black");
        {
            let mut enc = gpu.device.create_command_encoder(&Default::default());
            gfx::begin(&mut enc, &black.view, Some(wgpu::Color::TRANSPARENT));
            gpu.queue.submit(Some(enc.finish()));
        }
        let core = Core { gpu, ring, binds, scratch: ScratchPool::default(), pool: TexturePool::default(), layouts };
        let text = TextEngine::new(&core);
        let mut r = Renderer {
            core,
            text,
            p_over,
            p_over_bg,
            fresh: None,
            fresh_bg: [0.0; 4],
            p_blend,
            p_mask,
            p_shape,
            builtin: builtin.clone(),
            video: HashMap::new(),
            transitions: HashMap::new(),
            generators: HashMap::new(),
            warned: HashSet::new(),
            black,
            stats: RenderStats::default(),
        };
        let (solid, dissolve) = builtin::fallbacks(builtin);
        r.add_generators(vec![Box::new(solid)]);
        r.add_transitions(vec![Box::new(dissolve)]);
        r
    }

    pub fn gpu(&self) -> &Gpu {
        &self.core.gpu
    }

    /// Register effect passes (`razor_fx::passes(&gpu)`, `razor_color::passes(&gpu)`). Later
    /// registrations replace earlier ones for the same id.
    pub fn add_video_passes(&mut self, passes: Vec<Box<dyn VideoPass>>) {
        for p in passes {
            let p: Arc<dyn VideoPass> = Arc::from(p);
            for k in p.kinds() {
                self.video.insert(k, p.clone());
            }
        }
    }
    /// Register transitions (`razor_fx::transitions(&gpu)`), replacing the built-in dissolve.
    pub fn add_transitions(&mut self, passes: Vec<Box<dyn TransitionPass>>) {
        for p in passes {
            let p: Arc<dyn TransitionPass> = Arc::from(p);
            for k in p.kinds() {
                self.transitions.insert(k, p.clone());
            }
        }
    }
    /// Register generators (`razor_fx::generators(&gpu)`), replacing the built-in solid.
    pub fn add_generators(&mut self, passes: Vec<Box<dyn GeneratorPass>>) {
        for p in passes {
            let p: Arc<dyn GeneratorPass> = Arc::from(p);
            for k in p.kinds() {
                self.generators.insert(k, p.clone());
            }
        }
    }
    /// Ids with an implementation (for the registry coverage check).
    pub fn implemented(&self) -> Vec<&'static str> {
        let mut v: Vec<&'static str> = self.video.keys().chain(self.transitions.keys()).chain(self.generators.keys()).copied().collect();
        v.sort();
        v
    }

    /// Log once per key; the message is only built the first time.
    fn warn(&mut self, key: &str, msg: impl FnOnce() -> String) {
        if !self.warned.contains(key) {
            self.warned.insert(key.to_string());
            eprintln!("razor-render: {}", msg());
        }
    }

    /// Render into a frame from the internal pool. Hand it back with `recycle` when done so
    /// playback doesn't allocate.
    pub fn render(&mut self, graph: &FrameGraph, sources: &dyn FrameSources, width: u32, height: u32, scale: f32) -> anyhow::Result<Frame> {
        let out = self.core.pool.get_render(&self.core.gpu, width, height);
        self.render_into(graph, sources, &out, scale)?;
        Ok(out)
    }

    pub fn recycle(&mut self, f: Frame) {
        self.core.pool.put(f);
    }

    /// A pooled `FRAME_FORMAT` frame of this size (render targets), returned with `recycle`.
    pub fn frame(&mut self, width: u32, height: u32) -> Frame {
        self.core.pool.get_render(&self.core.gpu, width, height)
    }

    /// A pooled frame to upload media into: `format` from `Uploader::target_format`
    /// (`Rgba8Unorm` for 8-bit SDR, `FRAME_FORMAT` otherwise). Returned with `recycle`.
    pub fn media_frame(&mut self, width: u32, height: u32, format: wgpu::TextureFormat) -> Frame {
        self.core.pool.get_format(&self.core.gpu, width, height, format, razor_gpu::FRAME_USAGE_RENDER)
    }

    /// Render into `target` (any `FRAME_USAGE` frame, e.g. the viewer's texture). `scale` is
    /// the preview scale (target height over sequence height for a full-frame preview).
    pub fn render_into(&mut self, graph: &FrameGraph, sources: &dyn FrameSources, target: &Frame, scale: f32) -> anyhow::Result<()> {
        let t0 = Instant::now();
        for _ in 0..3 {
            self.core.ring.reset();
            self.core.pool.begin_frame();
            self.text.begin_frame();
            self.stats = RenderStats::default();
            let mut enc = self.core.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("razor frame") });
            if let Err(e) = self.draw_graph(&mut enc, graph, sources, target, scale, 0) {
                self.text.discard_frame(&mut self.core);
                return Err(e);
            }
            if self.core.ring.overflowed() {
                self.text.discard_frame(&mut self.core);
                self.core.ring.grow(&self.core.gpu, &self.core.layouts.ubo);
                continue;
            }
            self.core.ring.flush(&self.core.gpu);
            self.core.gpu.queue.submit(Some(enc.finish()));
            self.core.binds.end_frame();
            self.text.end_frame(&mut self.core);
            self.stats.text_misses = self.text.misses;
            self.stats.cpu_ms = t0.elapsed().as_secs_f64() * 1000.0;
            return Ok(());
        }
        anyhow::bail!("uniform ring kept overflowing")
    }

    fn draw_graph(&mut self, enc: &mut wgpu::CommandEncoder, graph: &FrameGraph, sources: &dyn FrameSources, target: &Frame, scale: f32, depth: u32) -> anyhow::Result<()> {
        // Nested sequences are see-through where nothing is drawn, like Premiere and Resolve;
        // only the top-level sequence fills its background color.
        let bg = if depth == 0 { clear_color(graph.background) } else { wgpu::Color::TRANSPARENT };
        gfx::begin(enc, &target.view, Some(bg));
        self.fresh = Some(target.view.clone());
        self.fresh_bg = [bg.r as f32, bg.g as f32, bg.b as f32, bg.a as f32];
        let canvas = [target.width as f64, target.height as f64];
        let g = G { canvas, px: canvas[0] / graph.width.max(1) as f64, scale, rate: graph.rate, sources, depth };
        for layer in &graph.layers {
            self.draw_layer(enc, g, layer, target)?;
        }
        for c in &graph.captions {
            self.draw_caption(enc, g, c, target);
        }
        Ok(())
    }

    fn draw_layer(&mut self, enc: &mut wgpu::CommandEncoder, g: G, layer: &Layer, target: &Frame) -> anyhow::Result<()> {
        self.stats.layers += 1;
        let xf = Xf::from_effect(layer.effect("razor.transform"));
        let (opacity, blend) = opacity_of(layer);
        let (cw, ch) = (target.width, target.height);
        let unit = g.canvas[0].min(g.canvas[1]) / 1080.0;
        let canvas_src = |view: wgpu::TextureView, tex: [u32; 2], rect: [f64; 4]| SrcDesc { view, tex, uv: [0.0, 0.0, 1.0, 1.0], frame: g.canvas, rect };
        match &layer.source {
            LayerSource::Media { media, time, .. } => {
                let Some(f) = g.sources.frame(*media, *time) else { return Ok(()) };
                let native = g.sources.native_size(*media).unwrap_or((f.width, f.height));
                let frame = fit_size(xf.fit, [native.0 as f64, native.1 as f64], g.canvas, g.px);
                let src = SrcDesc { view: f.view.clone(), tex: [f.width, f.height], uv: [0.0, 0.0, 1.0, 1.0], frame, rect: [0.0, 0.0, 1.0, 1.0] };
                self.place(enc, g, layer, src, &xf, opacity, blend, target)?;
            }
            LayerSource::Nested { graph } => {
                if g.depth >= 8 {
                    return Ok(());
                }
                let max = self.core.gpu.device.limits().max_texture_dimension_2d;
                let nw = ((graph.width as f64 * g.px).round() as u32).clamp(1, max);
                let nh = ((graph.height as f64 * g.px).round() as u32).clamp(1, max);
                let n = self.core.pool.get_render(&self.core.gpu, nw, nh);
                self.draw_graph(enc, graph, g.sources, &n, g.scale, g.depth + 1)?;
                let frame = fit_size(xf.fit, [graph.width as f64, graph.height as f64], g.canvas, g.px);
                let src = SrcDesc { view: n.view.clone(), tex: [nw, nh], uv: [0.0, 0.0, 1.0, 1.0], frame, rect: [0.0, 0.0, 1.0, 1.0] };
                let r = self.place(enc, g, layer, src, &xf, opacity, blend, target);
                self.core.pool.put(n);
                r?;
            }
            LayerSource::Title { title, local, duration } => {
                let a = text::title_anim(title, *local, *duration);
                if a.opacity <= 0.0 {
                    return Ok(());
                }
                let req = TextReq { text: &title.text, style: &title.style, position: title.position, max_width: title.max_width, reveal: a.reveal, highlight: None };
                let Some(t) = self.text.render(&mut self.core, enc, &req, [cw, ch]) else { return Ok(()) };
                let r = text::animate_rect(t.rect, t.block, &a, unit);
                let src = canvas_src(t.view, t.tex, [r[0] / g.canvas[0], r[1] / g.canvas[1], r[2] / g.canvas[0], r[3] / g.canvas[1]]);
                self.place(enc, g, layer, src, &xf, opacity * a.opacity as f32, blend, target)?;
            }
            LayerSource::Shape { shape } => {
                if let Some((tex, rect)) = self.draw_shape(enc, shape, g.canvas, unit) {
                    let src = canvas_src(tex.view.clone(), [tex.width, tex.height], rect);
                    let r = self.place(enc, g, layer, src, &xf, opacity, blend, target);
                    self.core.scratch.put(tex);
                    r?;
                }
            }
            LayerSource::Generator { effect } => {
                let Some(pass) = self.generators.get(effect.kind.as_str()).cloned() else {
                    self.warn(&effect.kind, || format!("no generator for {}", effect.kind));
                    return Ok(());
                };
                let out = self.core.pool.get(&self.core.gpu, cw, ch);
                gfx::begin(enc, &out.view, Some(wgpu::Color::TRANSPARENT));
                let res = {
                    let mut ctx = PassCtx { gpu: &self.core.gpu, encoder: enc, width: cw, height: ch, scale: g.scale, local: layer.local, rate: g.rate, pool: &mut self.core.pool, frame: [0.0; 4] };
                    pass.apply(&mut ctx, effect, &out)
                };
                if let Err(e) = res {
                    self.warn(&effect.kind, || format!("generator {} failed: {e:#}", effect.kind));
                } else {
                    let src = canvas_src(out.view.clone(), [cw, ch], [0.0, 0.0, 1.0, 1.0]);
                    self.place(enc, g, layer, src, &xf, opacity, blend, target)?;
                }
                self.core.pool.put(out);
            }
            LayerSource::Adjustment => {
                let Some(e) = self.apply_effects(enc, g, layer, target, [0.0, 0.0, g.canvas[0], g.canvas[1]]) else { return Ok(()) };
                let src = canvas_src(e.view.clone(), [cw, ch], [0.0, 0.0, 1.0, 1.0]);
                self.draw_src(enc, target, &src, &xf, opacity, blend);
                self.core.pool.put(e);
            }
            LayerSource::Transition { kind, progress, params, from, to } => {
                let pass = match self.transitions.get(kind.as_str()) {
                    Some(p) => p.clone(),
                    None => {
                        self.warn(kind, || format!("no transition {kind}, using cross dissolve"));
                        self.transitions["razor.transition.cross_dissolve"].clone()
                    }
                };
                let side = |r: &mut Self, l: &Option<Box<Layer>>, enc: &mut wgpu::CommandEncoder| -> anyhow::Result<Option<Frame>> {
                    let Some(l) = l else { return Ok(None) };
                    let f = r.core.pool.get_render(&r.core.gpu, cw, ch);
                    gfx::begin(enc, &f.view, Some(wgpu::Color::TRANSPARENT));
                    r.draw_layer(enc, g, l, &f)?;
                    Ok(Some(f))
                };
                let a = side(self, from, enc)?;
                let b = side(self, to, enc)?;
                let out = self.core.pool.get(&self.core.gpu, cw, ch);
                let res = {
                    let mut ctx = PassCtx { gpu: &self.core.gpu, encoder: enc, width: cw, height: ch, scale: g.scale, local: layer.local, rate: g.rate, pool: &mut self.core.pool, frame: [0.0; 4] };
                    pass.apply(&mut ctx, kind, params, *progress as f32, a.as_ref(), b.as_ref(), &out)
                };
                match res {
                    Ok(()) => {
                        let src = canvas_src(out.view.clone(), [cw, ch], [0.0, 0.0, 1.0, 1.0]);
                        self.draw_src(enc, target, &src, &Xf::default(), 1.0, 0);
                    }
                    Err(e) => self.warn(kind, || format!("transition {kind} failed: {e:#}")),
                }
                for f in [a, b, Some(out)].into_iter().flatten() {
                    self.core.pool.put(f);
                }
            }
        }
        Ok(())
    }

    /// Draw `src` onto `target` through the layer's effects and transform.
    #[allow(clippy::too_many_arguments)]
    fn place(&mut self, enc: &mut wgpu::CommandEncoder, g: G, layer: &Layer, src: SrcDesc, xf: &Xf, opacity: f32, blend: u32, target: &Frame) -> anyhow::Result<()> {
        if !has_fx(layer) {
            self.draw_src(enc, target, &src, xf, opacity, blend);
            return Ok(());
        }
        let (cw, ch) = (target.width, target.height);
        let item = self.core.pool.get_render(&self.core.gpu, cw, ch);
        gfx::begin(enc, &item.view, Some(wgpu::Color::TRANSPARENT));
        let base = Xf { fit: xf.fit, ..Xf::default() };
        self.draw_src(enc, &item, &src, &base, 1.0, 0);
        let fw = src.frame;
        let x0 = (g.canvas[0] - fw[0]) / 2.0;
        let y0 = (g.canvas[1] - fw[1]) / 2.0;
        let out = self.apply_effects(enc, g, layer, &item, [x0, y0, fw[0], fw[1]]);
        {
            let fx = out.as_ref().unwrap_or(&item);
            let e_src = SrcDesc {
                view: fx.view.clone(),
                tex: [cw, ch],
                uv: [0.0, 0.0, 1.0, 1.0],
                frame: fw,
                rect: [-x0 / fw[0], -y0 / fw[1], (g.canvas[0] - x0) / fw[0], (g.canvas[1] - y0) / fw[1]],
            };
            self.draw_src(enc, target, &e_src, xf, opacity, blend);
        }
        self.core.pool.put(item);
        if let Some(o) = out {
            self.core.pool.put(o);
        }
        Ok(())
    }

    /// Run the layer's effect stack on `input`. None when nothing ran (no effects, or all
    /// missing), so the caller uses the input as is. `frame` is the item frame inside `input`
    /// in pixels (x, y, w, h): mask coordinates are normalized to it.
    fn apply_effects(&mut self, enc: &mut wgpu::CommandEncoder, g: G, layer: &Layer, input: &Frame, frame: [f64; 4]) -> Option<Frame> {
        let mut cur: Option<Frame> = None;
        // AI mattes are per source frame; other layers use item time.
        let source_time = match &layer.source {
            LayerSource::Media { time, .. } => *time,
            _ => layer.local,
        };
        for e in layer.effects.iter().filter(|e| is_fx(e)) {
            let Some(pass) = self.video.get(e.kind.as_str()).cloned() else {
                self.warn(&e.kind, || format!("no pass for {}, passing through", e.kind));
                continue;
            };
            let inp = cur.as_ref().unwrap_or(input);
            let out = self.core.pool.get(&self.core.gpu, input.width, input.height);
            // Stabilize reads its per-frame solve by media time (razor-fx contract).
            let stab;
            let e_in: &ResolvedEffect = match &layer.source {
                LayerSource::Media { time, .. } if e.kind == "razor.distort.stabilize" => {
                    let mut c = e.clone();
                    c.params.insert("_source_time".to_string(), Value::Float(time.secs()));
                    stab = c;
                    &stab
                }
                _ => e,
            };
            let res = {
                let mut ctx = PassCtx {
                    gpu: &self.core.gpu,
                    encoder: enc,
                    width: input.width,
                    height: input.height,
                    scale: g.scale,
                    local: layer.local,
                    rate: g.rate,
                    pool: &mut self.core.pool,
                    frame: [frame[0] as f32, frame[1] as f32, frame[2] as f32, frame[3] as f32],
                };
                pass.apply(&mut ctx, e_in, inp, &out)
            };
            if let Err(err) = res {
                self.warn(&e.kind, || format!("{} failed: {err:#}", e.kind));
                self.core.pool.put(out);
                continue;
            }
            self.stats.effect_passes += 1;
            let out = match &e.mask {
                Some(m) if !m.shapes.is_empty() => {
                    let mixed = self.mask_mix(enc, g, source_time, frame, m, inp, &out);
                    self.core.pool.put(out);
                    mixed
                }
                _ => out,
            };
            if let Some(prev) = cur.replace(out) {
                self.core.pool.put(prev);
            }
        }
        cur
    }

    #[allow(clippy::too_many_arguments)]
    fn mask_mix(&mut self, enc: &mut wgpu::CommandEncoder, g: G, source_time: Time, frame: [f64; 4], mask: &ResolvedMask, input: &Frame, fx: &Frame) -> Frame {
        let (w, h) = (input.width as f64, input.height as f64);
        let unit = w.min(h) / 1080.0;
        // Normalized item-frame coordinates to pixels.
        let [fx0, fy0, fw, fh] = frame;
        let px = |x: f64, y: f64| [fx0 + x * fw, fy0 + y * fh];
        let mut u = MaskU { info: [0.0; 4], frame: f4(frame), shapes: [[0.0; 4]; 24], pts: [[0.0; 4]; 64] };
        // No matte frame (outside the matte's range, or not loaded) masks nothing.
        let mut matte_view = self.black.view.clone();
        let mut npts = 0usize;
        let shapes = &mask.shapes[..mask.shapes.len().min(8)];
        for (i, s) in shapes.iter().enumerate() {
            let kind = match s.kind {
                MaskKind::Rect => 0.0,
                MaskKind::Ellipse => 1.0,
                MaskKind::Pen => 2.0,
                MaskKind::Matte => 3.0,
            };
            let mode = match s.mode {
                MaskMode::Add => 0.0,
                MaskMode::Subtract => 1.0,
                MaskMode::Intersect => 2.0,
            };
            let r = s.rect;
            let (a, b) = (px(r[0], r[1]), px(r[0] + r[2], r[1] + r[3]));
            u.shapes[i * 3] = f4([a[0], a[1], b[0], b[1]]);
            u.shapes[i * 3 + 1] = [kind, mode, s.invert as u32 as f32, (s.opacity / 100.0).clamp(0.0, 1.0) as f32];
            let start = npts;
            if s.kind == MaskKind::Pen {
                let room = 128 - npts;
                let n = s.points.len();
                let take = n.min(room);
                for k in 0..take {
                    let p = s.points[k * n / take.max(1)];
                    let q = px(p[0], p[1]);
                    let (x, y) = (q[0] as f32, q[1] as f32);
                    let slot = &mut u.pts[npts / 2];
                    if npts % 2 == 0 {
                        slot[0] = x;
                        slot[1] = y;
                    } else {
                        slot[2] = x;
                        slot[3] = y;
                    }
                    npts += 1;
                }
            }
            if s.kind == MaskKind::Matte {
                if let Some(f) = s.matte.as_ref().and_then(|(p, _)| g.sources.matte(p, source_time)) {
                    matte_view = f.view.clone();
                }
            }
            u.shapes[i * 3 + 2] = [(s.feather * unit).max(0.0) as f32, (s.expansion * unit) as f32, start as f32, (npts - start) as f32];
        }
        let first_cuts = shapes.first().map(|s| s.mode != MaskMode::Add).unwrap_or(false);
        u.info = [shapes.len() as f32, if first_cuts { 1.0 } else { 0.0 }, w as f32, h as f32];
        let out = self.core.pool.get_render(&self.core.gpu, input.width, input.height);
        let off = self.core.ring.push(&u);
        let bg = self.core.bind(L_F3, &[&input.view, &fx.view, &matte_view]);
        {
            let mut rp = gfx::begin(enc, &out.view, None);
            rp.set_pipeline(&self.p_mask);
            rp.set_bind_group(0, &self.core.ring.bind, &[off]);
            rp.set_bind_group(1, &bg, &[]);
            rp.draw(0..3, 0..1);
        }
        self.stats.draws += 1;
        out
    }

    /// Draw a shape into a texture sized to its bounds. Returns it and its rect in normalized
    /// frame coordinates.
    fn draw_shape(&mut self, enc: &mut wgpu::CommandEncoder, s: &Shape, canvas: [f64; 2], unit: f64) -> Option<(gfx::Scratch, [f64; 4])> {
        let [x, y, w, h] = s.rect;
        let (ax, ay, bx, by) = (x * canvas[0], y * canvas[1], (x + w) * canvas[0], (y + h) * canvas[1]);
        let is_line = matches!(s.kind, ShapeKind::Line);
        let (stroke_c, sw) = match (s.stroke, is_line) {
            (Some((c, w)), _) => (c, (w * unit).max(0.0)),
            (None, true) => (s.fill.unwrap_or(Rgba::WHITE), 4.0 * unit),
            (None, false) => (Rgba::TRANSPARENT, 0.0),
        };
        let fill = if is_line { Rgba::TRANSPARENT } else { s.fill.unwrap_or(Rgba::TRANSPARENT) };
        if fill.a <= 0.0 && (sw <= 0.0 || stroke_c.a <= 0.0) {
            return None;
        }
        let margin = sw / 2.0 + 2.0;
        let x0 = (ax.min(bx) - margin).floor();
        let y0 = (ay.min(by) - margin).floor();
        let x1 = (ax.max(bx) + margin).ceil();
        let y1 = (ay.max(by) + margin).ceil();
        if x1 < 0.0 || y1 < 0.0 || x0 > canvas[0] || y1 - y0 < 1.0 || x1 - x0 < 1.0 {
            return None;
        }
        let max = self.core.gpu.device.limits().max_texture_dimension_2d;
        let tw = gfx::round_size((x1 - x0) as u32).min(max);
        let th = gfx::round_size((y1 - y0) as u32).min(max);
        let tex = self.core.scratch.get(&self.core.gpu, tw, th, FRAME_FORMAT);
        let c = [(ax + bx) / 2.0 - x0, (ay + by) / 2.0 - y0];
        let half = [(bx - ax).abs() / 2.0, (by - ay).abs() / 2.0];
        let (kind, radius) = match s.kind {
            ShapeKind::Rect { corner_radius } => (0.0, corner_radius * unit),
            ShapeKind::Ellipse => (1.0, 0.0),
            ShapeKind::Line => (2.0, 0.0),
        };
        let u = ShapeU {
            geo: f4([c[0], c[1], half[0], half[1]]),
            p: [kind, radius as f32, sw as f32, 0.0],
            fill: [fill.r, fill.g, fill.b, fill.a],
            stroke: [stroke_c.r, stroke_c.g, stroke_c.b, stroke_c.a],
            line: f4([ax - x0, ay - y0, bx - x0, by - y0]),
        };
        let off = self.core.ring.push(&u);
        {
            let mut rp = gfx::begin(enc, &tex.view, Some(wgpu::Color::TRANSPARENT));
            rp.set_pipeline(&self.p_shape);
            rp.set_bind_group(0, &self.core.ring.bind, &[off]);
            rp.draw(0..3, 0..1);
        }
        self.stats.draws += 1;
        let rect = [x0 / canvas[0], y0 / canvas[1], (x0 + tw as f64) / canvas[0], (y0 + th as f64) / canvas[1]];
        Some((tex, rect))
    }

    fn draw_caption(&mut self, enc: &mut wgpu::CommandEncoder, g: G, c: &CaptionDraw, target: &Frame) {
        let unit = g.canvas[0].min(g.canvas[1]) / 1080.0;
        let current = c.words.iter().rposition(|(_, spoken)| *spoken);
        let mut anim = text::Anim::default();
        let (txt, highlight): (&str, Option<(usize, Rgba)>) = match c.look {
            CaptionLook::Subtitle => (&c.text, None),
            CaptionLook::Highlight => (&c.text, current.map(|i| (i, c.highlight.unwrap_or(Rgba::rgb(1.0, 0.83, 0.0))))),
            CaptionLook::WordPop => {
                let i = current.unwrap_or(0);
                let Some((w, _)) = c.words.get(i) else { return };
                if let Some(age) = c.current_word_age {
                    let p = (age.secs() / 0.18).clamp(0.0, 1.0);
                    let c1 = 1.70158;
                    let back = 1.0 + (c1 + 1.0) * (p - 1.0).powi(3) + c1 * (p - 1.0).powi(2);
                    anim.scale = 0.6 + 0.4 * back;
                    anim.opacity = (p / 0.35).clamp(0.0, 1.0);
                }
                (w.as_str(), None)
            }
        };
        let req = TextReq { text: txt, style: &c.style, position: c.position, max_width: 0.9, reveal: Reveal::All, highlight };
        let Some(t) = self.text.render(&mut self.core, enc, &req, [target.width, target.height]) else { return };
        let r = text::animate_rect(t.rect, t.block, &anim, unit);
        let src = SrcDesc { view: t.view, tex: t.tex, uv: [0.0, 0.0, 1.0, 1.0], frame: g.canvas, rect: [r[0] / g.canvas[0], r[1] / g.canvas[1], r[2] / g.canvas[0], r[3] / g.canvas[1]] };
        self.draw_src(enc, target, &src, &Xf::default(), anim.opacity as f32, 0);
    }

    /// One quad: `src` through `xf` onto `target`.
    fn draw_src(&mut self, enc: &mut wgpu::CommandEncoder, target: &Frame, src: &SrcDesc, xf: &Xf, opacity: f32, blend: u32) {
        if opacity <= 0.0 {
            return;
        }
        let canvas = [target.width as f64, target.height as f64];
        let m = item_affine(xf, src.frame, canvas);
        let ax = m.axis_px();
        if ax[0] < 1e-6 || ax[1] < 1e-6 {
            return;
        }
        let shown = geom::flip_rect(src.rect, xf.flip_h, xf.flip_v);
        let vis = geom::intersect(xf.crop_rect(), shown);
        if geom::is_empty(vis) {
            return;
        }
        let (mu, mv) = (1.5 / ax[0], 1.5 / ax[1]);
        let quad = [vis[0] - mu, vis[1] - mv, vis[2] + mu, vis[3] + mv];
        let b = geom::bounds(&m, quad);
        if b[2] < 0.0 || b[3] < 0.0 || b[0] > canvas[0] || b[1] > canvas[1] {
            return;
        }
        let tex_x = src.tex[0] as f64 * (src.uv[2] - src.uv[0]);
        let tex_y = src.tex[1] as f64 * (src.uv[3] - src.uv[1]);
        let out_x = ax[0] * (src.rect[2] - src.rect[0]);
        let out_y = ax[1] * (src.rect[3] - src.rect[1]);
        let minify = (tex_x / out_x.max(1e-9)).max(tex_y / out_y.max(1e-9));
        // First draw on a just-cleared target that covers all of it: blend over the known
        // clear color in the shader instead of reading the target back.
        let fresh = self.fresh.as_ref() == Some(&target.view);
        if fresh {
            self.fresh = None;
        }
        let vb = geom::bounds(&m, vis);
        let covers = m.b == 0.0 && m.c == 0.0 && vb[0] <= 1e-3 && vb[1] <= 1e-3 && vb[2] >= canvas[0] - 1e-3 && vb[3] >= canvas[1] - 1e-3;
        let over_bg = fresh && blend == 0 && covers;
        let u = LayerU {
            m0: f4([m.a, m.b, m.c, m.d]),
            m1: f4([m.e, m.f, canvas[0], canvas[1]]),
            quad: f4(quad),
            vis: f4(vis),
            src_rect: f4(src.rect),
            src_uv: f4(src.uv),
            p: [opacity.clamp(0.0, 1.0), blend as f32, xf.flip_h as u32 as f32, xf.flip_v as u32 as f32],
            p2: [minify as f32, 1.0 / src.tex[0].max(1) as f32, 1.0 / src.tex[1].max(1) as f32, 0.0],
            bg: self.fresh_bg,
        };
        let off = self.core.ring.push(&u);
        let sbg = self.core.bind(L_F1, &[&src.view]);
        self.stats.draws += 1;
        if blend == 0 {
            let mut rp = gfx::begin(enc, &target.view, None);
            rp.set_pipeline(if over_bg { &self.p_over_bg } else { &self.p_over });
            rp.set_bind_group(0, &self.core.ring.bind, &[off]);
            rp.set_bind_group(1, &sbg, &[]);
            rp.draw(0..4, 0..1);
        } else {
            let tmp = self.core.pool.get_render(&self.core.gpu, target.width, target.height);
            enc.copy_texture_to_texture(target.texture.as_image_copy(), tmp.texture.as_image_copy(), target.texture.size());
            let dbg = self.core.bind(L_F1, &[&tmp.view]);
            {
                let mut rp = gfx::begin(enc, &target.view, None);
                rp.set_pipeline(&self.p_blend);
                rp.set_bind_group(0, &self.core.ring.bind, &[off]);
                rp.set_bind_group(1, &sbg, &[]);
                rp.set_bind_group(2, &dbg, &[]);
                rp.draw(0..4, 0..1);
            }
            self.core.pool.put(tmp);
        }
    }

    /// One decoded frame, already upright, fitted into `target` on black (the source monitor,
    /// razor-engine's `Compositor::render_single`). `None` draws black.
    pub fn render_single_into(&mut self, frame: Option<&Frame>, target: &Frame) -> anyhow::Result<()> {
        struct One<'a>(Option<&'a Frame>);
        impl FrameSources for One<'_> {
            fn frame(&self, _: MediaId, _: Time) -> Option<&Frame> {
                self.0
            }
        }
        let graph = FrameGraph {
            width: target.width,
            height: target.height,
            rate: Rate::FPS_30,
            time: Time::ZERO,
            background: Rgba::BLACK,
            layers: vec![Layer {
                item: ItemId(0),
                track: TrackId(0),
                local: Time::ZERO,
                duration: Time::ZERO,
                source: LayerSource::Media { media: MediaId(0), time: Time::ZERO, blend: FrameBlend::Nearest, rate: 1.0 },
                effects: Vec::new(),
            }],
            captions: Vec::new(),
        };
        self.render_into(&graph, &One(frame), target, 1.0)
    }

    /// Read a frame back as straight-alpha RGBA8, tightly packed. Blocks until the GPU is
    /// done: worker threads only (export, thumbnails, the AI look tool, tests).
    pub fn read_rgba8(&mut self, frame: &Frame) -> anyhow::Result<Vec<u8>> {
        let p = self.begin_read(frame);
        p.wait(&self.core.gpu)
    }

    /// Start reading a frame back without blocking. Poll it with `PendingRead::try_take`.
    pub fn begin_read(&mut self, frame: &Frame) -> crate::readback::PendingRead {
        crate::readback::begin(&self.core.gpu, &self.builtin, &mut self.core.pool, frame)
    }

    /// Read a frame back as NV12 (Y plane then interleaved UV, tightly packed) converted on
    /// the GPU with `matrix` and range. For the encoder; blocks like `read_rgba8`.
    pub fn read_nv12(&mut self, frame: &Frame, matrix: crate::frame::ColorMatrix, full_range: bool) -> anyhow::Result<Vec<u8>> {
        let p = crate::readback::begin_nv12(&self.core.gpu, &self.builtin, &mut self.core.pool, frame, matrix, full_range)?;
        p.wait(&self.core.gpu)
    }

    /// Fonts load on a background thread; tests and export call this to wait for them.
    pub fn wait_fonts(&mut self) {
        self.text.font_system();
    }

    /// Size in output pixels of a title's text block as this renderer lays it out on a
    /// `width` x `height` frame (see `TextEngine::block_size`).
    pub fn text_block_size(&mut self, title: &Title, width: u32, height: u32) -> Option<[f64; 2]> {
        self.text.block_size(&title.text, &title.style, title.max_width, [width, height])
    }

    /// Bind groups held in the cache (should stay flat during playback).
    pub fn cached_bind_groups(&self) -> usize {
        self.core.binds.len()
    }
}
