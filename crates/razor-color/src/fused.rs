//! Fused grade: a run of consecutive color effects in ONE fullscreen pass.
//!
//! Every color pass reads a full Rgba16Float frame and writes one (16 bytes per pixel moved, a
//! 1080p frame is 33 MB). A typical grade (basic, wheels, curves, a look, a vignette) is five of
//! those, which on an 8 GB/s card costs more than the decode. `FusedGrade` generates one shader
//! per combination of stages (cached by signature) that chains the per-pixel grade functions of
//! the individual shaders, so the run reads its input once and writes its output once.
//!
//! The math is not re-implemented: each pass's WGSL exposes its grade as a binding-free function
//! (above its `@entry` line) and the fused shader pastes those functions in and calls them in
//! order, with the same uniforms the stand-alone passes build (`Kit::prepare`). Between stages
//! it does what a store and a load would do (clamp to +-1000, premultiply, un-premultiply) in
//! 32-bit floats, skipping the half-float rounding of each intermediate frame.
//!
//! Accuracy (tests/fused.rs): on display values the fused result is within 0.5/255 of the
//! passes one by one wherever that chain is stable under its own half-float rounding. A small
//! share of pixels (colors pushed far out of gamut, hue keys on near-grays, zigzag curves) are
//! ill-conditioned: one half-float step in an intermediate frame swings the one-by-one result by
//! several 8-bit steps, and there the fused result (rounded less) differs by no more than that
//! noise. Reproducing the rounding with pack2x16float was tried and matched worse, since the two
//! shaders' 32-bit values already differ by an ulp before rounding.
//!
//! What can share a pass (see `fusable_run`):
//! - Pointwise stages fuse anywhere. Vignette depends on the pixel's position but on no other
//!   pixel, so it fuses too (a 3D LUT bake could not do that).
//! - The qualifier's key is computed inline from the stage's input. With matte blur on, the key
//!   needs neighbors, so a blurred qualifier only opens a run: its key and blur passes (small R16
//!   mattes) run first from the run's input and the fused pass reads the matte.
//! - Creative sharpen reads neighbors of its input, so a sharpening creative only opens a run.
//! - An effect with a mask stays on its own: the compositor mixes each masked effect's input and
//!   output through its mask, which needs both frames.
//!
//! A combination seen for the first time is compiled on a background thread; until it is ready
//! `apply` runs the stages one by one (exactly the stand-alone passes), so playback never stalls
//! on a shader compile. Exports can call `set_background_compile(false)` to compile inline.

use crate::passes::{Geom, Kit, Owned, Stage, extra_bindings, reads_neighbors};
use crate::shared::{COLOR_WGSL, Extra, SLOT, Shader, Uniform};
use razor_core::ResolvedEffect;
use razor_gpu::{FRAME_FORMAT, Frame, Gpu, PassCtx, wgpu};
use std::collections::HashMap;
use std::fmt::Write;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Most effects one fused pass takes (a longer run is split). Keeps the uniform at 4 KB.
pub const MAX_FUSED: usize = 16;
/// Extra sampled textures a fused shader may bind (WebGPU's guaranteed 16, minus the input).
const MAX_TEXTURES: u32 = 15;
/// Extra samplers a fused shader may bind (16, minus the shared clamp sampler).
const MAX_SAMPLERS: u32 = 15;
/// Uniform ring slots (each MAX_FUSED * 256 bytes).
const RING_SLOTS: u64 = 512;
const RUN_SLOT: u64 = SLOT * MAX_FUSED as u64;

/// How many effects from the start of `effects` one `FusedGrade::apply` can take: 0 when the
/// first is not a color effect (or has a mask), else the length of the run of unmasked color
/// effects that ends before the next effect that has to see its real input (creative with
/// sharpen, qualifier with matte blur), a non-color or masked effect, the binding budget, or
/// `MAX_FUSED`. Depends on params and the preview `scale` only (no GPU work).
pub fn fusable_run(effects: &[ResolvedEffect], scale: f32) -> usize {
    let mut tex = 0;
    let mut samplers = 0;
    for (i, e) in effects.iter().enumerate() {
        if i == MAX_FUSED || e.mask.is_some() || !crate::KINDS.contains(&e.kind.as_str()) {
            return i;
        }
        if i > 0 && reads_neighbors(e, scale) {
            return i;
        }
        let (t, s) = extra_bindings(e, scale);
        tex += t;
        samplers += s;
        if tex > MAX_TEXTURES || samplers > MAX_SAMPLERS {
            return i;
        }
    }
    effects.len()
}

/// Splits an item's effect stack into the runs worth fusing: every returned range has two or
/// more effects and can go to `FusedGrade::apply` as `&effects[range]`. Effects outside the
/// ranges run through their own `VideoPass` as before.
pub fn fusable_runs(effects: &[ResolvedEffect], scale: f32) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < effects.len() {
        let n = fusable_run(&effects[i..], scale);
        if n >= 2 {
            out.push(i..i + n);
        }
        i += n.max(1);
    }
    out
}

/// What one `apply` did, for logs and the playback HUD.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct FusedStats {
    /// Effects in the slice.
    pub effects: usize,
    /// Effects that change the picture (the rest are at their defaults).
    pub active: usize,
    /// Full-frame passes (Rgba16Float read plus write) the stand-alone passes would run: one per
    /// effect, a copy for an effect at its defaults.
    pub frame_passes_unfused: usize,
    /// Full-frame passes this apply ran.
    pub frame_passes: usize,
    /// R16Float matte passes (qualifier key and blur), the same either way unless keyed inline.
    pub matte_passes_unfused: usize,
    pub matte_passes: usize,
    /// True when the fused shader was still compiling and the stages ran one by one.
    pub fell_back: bool,
}

impl FusedStats {
    /// Estimated frame-texture traffic avoided at `width` x `height`: each full-frame pass reads
    /// and writes 8 bytes per pixel, each matte pass reads a frame (8) or matte (2) and writes 2.
    /// Lookup textures are a few KB and stay in cache, so they are left out.
    pub fn bytes_saved(&self, width: u32, height: u32) -> u64 {
        let px = width as u64 * height as u64;
        let frame = 16 * px * (self.frame_passes_unfused as u64).saturating_sub(self.frame_passes as u64);
        let matte = 6 * px * (self.matte_passes_unfused as u64).saturating_sub(self.matte_passes as u64);
        frame + matte
    }
}

/// One stage of a fused shader. The signature of a run is its list of these.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
enum Sig {
    Draw(Shader),
    /// Qualifier keyed inline from the stage's input.
    QualInline,
    /// Qualifier reading a (blurred) matte texture keyed from the run's input.
    QualMatte,
}

struct FusedPipe {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

type Slot = Arc<OnceLock<FusedPipe>>;

/// Applies runs of color effects in one pass. Create once (it shares pipelines and lookup
/// caches with the passes from the same `color_passes_and_fused` call, or owns its own).
pub struct FusedGrade {
    kit: Arc<Kit>,
    ring: wgpu::Buffer,
    cursor: AtomicU64,
    pipes: Mutex<HashMap<Vec<Sig>, Slot>>,
    background: AtomicBool,
}

impl FusedGrade {
    /// A fused grade with its own caches. Prefer `crate::passes_and_fused` to share them with
    /// the stand-alone passes.
    pub fn new(gpu: &Gpu) -> FusedGrade {
        FusedGrade::with_kit(Arc::new(Kit::new(Arc::new(crate::shared::Shared::new(gpu)))))
    }

    pub(crate) fn with_kit(kit: Arc<Kit>) -> FusedGrade {
        let ring = kit.s.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("razor-color fused uniform ring"),
            size: RUN_SLOT * RING_SLOTS,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        FusedGrade { kit, ring, cursor: AtomicU64::new(0), pipes: Mutex::new(HashMap::new()), background: AtomicBool::new(true) }
    }

    /// Off: a new combination compiles inside `apply` (export, tests). On (the default): it
    /// compiles on a background thread and `apply` runs the stages one by one meanwhile.
    pub fn set_background_compile(&self, on: bool) {
        self.background.store(on, Ordering::Relaxed);
    }

    /// `fusable_run` for convenience.
    pub fn fusable_run(&self, effects: &[ResolvedEffect], scale: f32) -> usize {
        fusable_run(effects, scale)
    }

    /// Applies `effects` (a slice `fusable_run` accepts in full) from `input` into `output`,
    /// which must be different textures of the same size, like a `VideoPass`. The picture is
    /// what applying the stand-alone passes one after another gives, without the half-float
    /// rounding between them.
    pub fn apply(&self, ctx: &mut PassCtx, effects: &[ResolvedEffect], input: &Frame, output: &Frame) -> anyhow::Result<FusedStats> {
        anyhow::ensure!(
            fusable_run(effects, ctx.scale) == effects.len(),
            "these {} effects can't share one pass (fusable_run says {})",
            effects.len(),
            fusable_run(effects, ctx.scale)
        );
        let geom = Geom { width: input.width, height: input.height, scale: ctx.scale };
        let mut stages = Vec::with_capacity(effects.len());
        for e in effects {
            stages.push(self.kit.prepare(e, geom)?);
        }
        let mut stats = FusedStats { effects: effects.len(), frame_passes_unfused: effects.len(), ..Default::default() };
        for s in &stages {
            if let Stage::Qualifier { blur, .. } = s {
                stats.matte_passes_unfused += if blur.is_some() { 3 } else { 1 };
            }
        }
        let active: Vec<&Stage> = stages.iter().filter(|s| !matches!(s, Stage::Copy)).collect();
        stats.active = active.len();
        if active.is_empty() {
            self.kit.run_stage(ctx.encoder, &Stage::Copy, input, output);
            stats.frame_passes = 1;
            return Ok(stats);
        }
        if active.len() == 1 {
            // One stage: the stand-alone pass is already a single pass.
            self.kit.run_stage(ctx.encoder, active[0], input, output);
            stats.frame_passes = 1;
            stats.matte_passes = stats.matte_passes_unfused;
            return Ok(stats);
        }
        let sig: Vec<Sig> = active
            .iter()
            .map(|s| match s {
                Stage::Draw { shader, .. } => Sig::Draw(*shader),
                Stage::Qualifier { blur: Some(_), .. } => Sig::QualMatte,
                Stage::Qualifier { blur: None, .. } => Sig::QualInline,
                Stage::Copy => unreachable!(),
            })
            .collect();
        let Some(slot) = self.pipe(&sig) else {
            // Still compiling: the stages one by one through pooled scratch frames.
            let mut cur: Option<Frame> = None;
            for (i, s) in active.iter().enumerate() {
                let last = i + 1 == active.len();
                let dst = if last { None } else { Some(ctx.pool.get(ctx.gpu, input.width, input.height)) };
                let src = cur.as_ref().unwrap_or(input);
                self.kit.run_stage(ctx.encoder, s, src, dst.as_ref().unwrap_or(output));
                if let Some(f) = cur.take() {
                    ctx.pool.put(f);
                }
                cur = dst;
            }
            stats.frame_passes = active.len();
            stats.matte_passes = stats.matte_passes_unfused;
            stats.fell_back = true;
            return Ok(stats);
        };
        let pipe = slot.get().expect("pipe() returns ready slots");

        // Uniforms: one 256-byte block per stage.
        let mut data = vec![0.0f32; active.len() * 64];
        let mut binds: Vec<Owned> = Vec::new();
        for (i, s) in active.iter().enumerate() {
            let block = &mut data[i * 64..(i + 1) * 64];
            match s {
                Stage::Draw { u, binds: b, neighbors, .. } => {
                    debug_assert!(!*neighbors || i == 0, "a stage that reads neighbors must open the run");
                    block.copy_from_slice(u);
                    binds.extend(b.iter().cloned());
                }
                Stage::Qualifier { key, blur, apply } => {
                    pack_qualifier(block, key, apply);
                    if blur.is_some() {
                        debug_assert_eq!(i, 0, "a blurred qualifier must open the run");
                        binds.push(Owned::View(self.kit.key_matte(ctx.encoder, input, key, *blur)));
                        stats.matte_passes += 3;
                    }
                }
                Stage::Copy => unreachable!(),
            }
        }
        let slot = self.cursor.fetch_add(1, Ordering::Relaxed) % RING_SLOTS;
        let off = slot * RUN_SLOT;
        self.kit.s.gpu.queue.write_buffer(&self.ring, off, bytemuck::cast_slice(&data));

        let mut entries = vec![
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&input.view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.kit.s.linear_clamp) },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &self.ring,
                    offset: 0,
                    size: wgpu::BufferSize::new(SLOT * active.len() as u64),
                }),
            },
        ];
        for (i, b) in binds.iter().enumerate() {
            let resource = match b {
                Owned::View(v) => wgpu::BindingResource::TextureView(v),
                Owned::Sampler(s) => wgpu::BindingResource::Sampler(s),
            };
            entries.push(wgpu::BindGroupEntry { binding: 3 + i as u32, resource });
        }
        let bg = ctx.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("razor-color fused"), layout: &pipe.layout, entries: &entries });
        let mut rp = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("razor-color fused grade"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &output.view,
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
        rp.set_bind_group(0, &bg, &[off as u32]);
        rp.draw(0..3, 0..1);
        stats.frame_passes = 1;
        Ok(stats)
    }

    /// The pipeline for `sig`, compiling it (inline or in the background) on first sight.
    fn pipe(&self, sig: &[Sig]) -> Option<Slot> {
        let (slot, fresh) = {
            let mut map = self.pipes.lock().unwrap();
            match map.get(sig) {
                Some(s) => (s.clone(), false),
                None => {
                    let s: Slot = Arc::new(OnceLock::new());
                    map.insert(sig.to_vec(), s.clone());
                    (s, true)
                }
            }
        };
        if slot.get().is_some() {
            return Some(slot);
        }
        if !self.background.load(Ordering::Relaxed) {
            slot.get_or_init(|| build_pipe(&self.kit.s.gpu, sig));
            return Some(slot);
        }
        if fresh {
            let (gpu, sig, s) = (self.kit.s.gpu.clone(), sig.to_vec(), slot.clone());
            let _ = std::thread::Builder::new().name("razor-color fused pipeline".into()).spawn(move || {
                s.get_or_init(|| build_pipe(&gpu, &sig));
            });
        }
        None
    }

    /// Number of distinct fused shaders compiled or compiling (for tests and the HUD).
    pub fn cached_shaders(&self) -> usize {
        self.pipes.lock().unwrap().len()
    }
}

/// The qualifier's key uniform (3 vec4) then its apply uniform (5 vec4) in one block.
fn pack_qualifier(block: &mut [f32], key: &Uniform, apply: &Uniform) {
    block[..12].copy_from_slice(&key[..12]);
    block[12..32].copy_from_slice(&apply[..20]);
}

/// Everything above a shader's `@entry` line: its param struct and grade function.
fn lib_part(s: Shader) -> &'static str {
    let src = s.source();
    match src.find("// @entry") {
        Some(i) => &src[..i],
        None => panic!("{s:?} has no @entry line"),
    }
}

/// Generates the fused WGSL for a signature.
fn fused_source(sig: &[Sig]) -> String {
    let mut out = String::new();
    out.push_str(include_str!("shaders/fs.wgsl"));
    out.push('\n');
    out.push_str(COLOR_WGSL);
    out.push('\n');
    let mut seen: Vec<Shader> = Vec::new();
    let mut need = |s: Shader, out: &mut String| {
        if !seen.contains(&s) {
            seen.push(s);
            out.push_str(lib_part(s));
            out.push('\n');
        }
    };
    for s in sig {
        match s {
            Sig::Draw(sh) => need(*sh, &mut out),
            Sig::QualInline | Sig::QualMatte => {
                need(Shader::QualMatte, &mut out);
                need(Shader::QualApply, &mut out);
            }
        }
    }
    if sig.iter().any(|s| matches!(s, Sig::QualInline | Sig::QualMatte)) {
        out.push_str("struct PQual {\n    key: PQualMatte,\n    apply: PQualApply,\n};\n\n");
    }
    out.push_str("struct Fused {\n");
    for (i, s) in sig.iter().enumerate() {
        let ty = match s {
            Sig::Draw(sh) => struct_name(*sh),
            _ => "PQual",
        };
        let _ = writeln!(out, "    @size(256) s{i}: {ty},");
    }
    out.push_str("};\n@group(0) @binding(2) var<uniform> fu: Fused;\n");
    let mut b = 3;
    let mut calls = String::new();
    for (i, s) in sig.iter().enumerate() {
        let mut args = Vec::new();
        for e in extras_of(*s) {
            let ty = match e {
                Extra::Tex2d => "texture_2d<f32>",
                Extra::Tex3d => "texture_3d<f32>",
                Extra::Sampler => "sampler",
            };
            let _ = writeln!(out, "@group(0) @binding({b}) var x{b}: {ty};");
            args.push(format!("x{b}"));
            b += 1;
        }
        let a = |k: usize| args[k].as_str();
        let u = format!("fu.s{i}");
        let call = match s {
            Sig::Draw(Shader::Basic) => format!("basic_grade({u}, c)"),
            Sig::Draw(Shader::Wheels) => format!("wheels_grade({u}, c)"),
            Sig::Draw(Shader::Curves) => format!("curves_grade({u}, c, {})", a(0)),
            Sig::Draw(Shader::HueCurves) => format!("hue_curves_grade({u}, c, {}, {})", a(0), a(1)),
            Sig::Draw(Shader::Lut) => format!("lut_grade({u}, c, {}, {})", a(0), a(1)),
            Sig::Draw(Shader::Creative) => format!("creative_grade({u}, c, in.pos.xy, {})", a(0)),
            Sig::Draw(Shader::Vignette) => format!("vignette_grade({u}, c, in.pos.xy)"),
            Sig::Draw(Shader::Bw) => format!("bw_grade({u}, c)"),
            Sig::Draw(Shader::Tint) => format!("tint_grade({u}, c)"),
            Sig::Draw(Shader::Match) => format!("match_grade({u}, c)"),
            Sig::Draw(Shader::Auto) => format!("auto_grade({u}, c)"),
            Sig::QualInline => format!("qual_apply_grade({u}.apply, c, qual_key({u}.key, c))"),
            Sig::QualMatte => format!("qual_apply_grade({u}.apply, c, textureLoad({}, vec2<i32>(floor(in.pos.xy)), 0).r)", a(0)),
            Sig::Draw(other) => unreachable!("{other:?} is not a grading stage"),
        };
        if i > 0 {
            // What storing the previous stage's frame and loading it back does, in 32-bit floats.
            calls.push_str("    c = unpremul(finish(c.rgb, c.a));\n");
        }
        let _ = writeln!(calls, "    c = {call};");
    }
    out.push_str("\n@fragment\nfn fs_main(in: VsOut) -> @location(0) vec4<f32> {\n    var c = load_src(in.pos);\n");
    out.push_str(&calls);
    out.push_str("    return finish(c.rgb, c.a);\n}\n");
    out
}

fn struct_name(s: Shader) -> &'static str {
    match s {
        Shader::Basic => "PBasic",
        Shader::Wheels => "PWheels",
        Shader::Curves => "PCurves",
        Shader::HueCurves => "PHueCurves",
        Shader::Lut => "PLut",
        Shader::Creative => "PCreative",
        Shader::Vignette => "PVignette",
        Shader::Bw => "PBw",
        Shader::Tint => "PTint",
        Shader::Match => "PMatch",
        Shader::Auto => "PAuto",
        other => unreachable!("{other:?} is not a grading stage"),
    }
}

fn extras_of(s: Sig) -> &'static [Extra] {
    match s {
        Sig::Draw(sh) => sh.extras(),
        Sig::QualInline => &[],
        Sig::QualMatte => &[Extra::Tex2d],
    }
}

fn build_pipe(gpu: &Gpu, sig: &[Sig]) -> FusedPipe {
    let d = &gpu.device;
    let src = fused_source(sig);
    let module = d.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("razor-color fused shader"), source: wgpu::ShaderSource::Wgsl(src.into()) });
    let fs = wgpu::ShaderStages::FRAGMENT;
    let tex = |binding, dim| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: fs,
        ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: dim, multisampled: false },
        count: None,
    };
    let sampler = |binding| wgpu::BindGroupLayoutEntry { binding, visibility: fs, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None };
    let mut entries = vec![
        tex(0, wgpu::TextureViewDimension::D2),
        sampler(1),
        wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: fs,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: wgpu::BufferSize::new(SLOT * sig.len() as u64),
            },
            count: None,
        },
    ];
    let mut b = 3;
    for s in sig {
        for e in extras_of(*s) {
            entries.push(match e {
                Extra::Tex2d => tex(b, wgpu::TextureViewDimension::D2),
                Extra::Tex3d => tex(b, wgpu::TextureViewDimension::D3),
                Extra::Sampler => sampler(b),
            });
            b += 1;
        }
    }
    let layout = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("razor-color fused layout"), entries: &entries });
    let pl = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("razor-color fused pipeline layout"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("razor-color fused pipeline"),
        layout: Some(&pl),
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_main"), compilation_options: Default::default(), buffers: &[] },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format: FRAME_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    });
    FusedPipe { pipeline, layout }
}
