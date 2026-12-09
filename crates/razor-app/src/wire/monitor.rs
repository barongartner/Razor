//! The program and source monitors on the playback engine. The engine's frames are razor-gpu
//! textures holding gamma-encoded, premultiplied values; egui samples textures as linear, so
//! each new frame is drawn once into an sRGB display texture (one tiny pass on the shared
//! device) and that texture is what egui shows.
//!
//! Both monitors play on their own engine (the source monitor plays the clip with its sound,
//! like the program). The runtime pauses one engine when the other starts, and the one playing
//! has the audio output. While an engine plays, the shell follows its clock; when the engine
//! stops by itself (the end, or the source's out mark) the shell stops with it, so the next
//! Play starts over instead of pausing a playback that already ended.

use crate::monitors::{FrameRequest, MonitorImage, MonitorSource, Transport};
use eframe::egui;
use eframe::egui_wgpu::RenderState;
use razor_core::{MediaId, SequenceId, Time};
use razor_engine::{Presented, ShuttleKey};
use razor_gpu::wgpu;
use razor_engine::Stats;
use razor_runtime::{GpuFrame, Runtime};
use std::sync::Arc;

const BLIT_WGSL: &str = r#"
@group(0) @binding(0) var t_src: texture_2d<f32>;
@group(0) @binding(1) var s_src: sampler;
struct VO { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };
@vertex fn vs(@builtin(vertex_index) i: u32) -> VO {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    var o: VO;
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    o.uv = vec2<f32>(x, y);
    return o;
}
fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}
@fragment fn fs(v: VO) -> @location(0) vec4<f32> {
    let c = textureSample(t_src, s_src, v.uv);
    let a = max(c.a, 0.000001);
    let straight = clamp(c.rgb / a, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(to_linear(straight) * c.a, c.a);
}
"#;

/// Draws razor-gpu frames into egui-ready sRGB textures.
pub struct Blitter {
    pipeline: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl Blitter {
    pub fn new(device: &wgpu::Device) -> Blitter {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("razor monitor blit"), source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()) });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("razor monitor blit"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("razor monitor blit"), bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("razor monitor blit"),
            layout: Some(&layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState { format: wgpu::TextureFormat::Rgba8UnormSrgb, blend: None, write_mask: wgpu::ColorWrites::ALL })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        Blitter { pipeline, bgl, sampler }
    }

    fn draw(&self, device: &wgpu::Device, queue: &wgpu::Queue, src: &wgpu::TextureView, dst: &wgpu::TextureView) {
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("razor monitor blit"),
            layout: &self.bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(src) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) }],
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("razor monitor blit") });
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("razor monitor blit"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: dst,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&self.pipeline);
            rp.set_bind_group(0, &bg, &[]);
            rp.draw(0..3, 0..1);
        }
        queue.submit([enc.finish()]);
    }
}

/// One sRGB display texture registered with egui, redrawn when the source frame changes.
pub struct Display {
    tex: Option<(wgpu::Texture, wgpu::TextureView, [u32; 2])>,
    id: Option<egui::TextureId>,
    last: usize,
    /// For `RAZOR_DEBUG_FRAMES` file names.
    pub label: String,
    dumped: u32,
}

/// Debug: read a display texture back and save it (`RAZOR_DEBUG_FRAMES=<dir>`). Blocks.
fn dump(rs: &RenderState, tex: &wgpu::Texture, size: [u32; 2], path: &std::path::Path) {
    let bpr = (size[0] * 4).div_ceil(256) * 256;
    let buf = rs.device.create_buffer(&wgpu::BufferDescriptor { label: Some("razor debug dump"), size: (bpr * size[1]) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut enc = rs.device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr), rows_per_image: None } },
        wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
    );
    rs.queue.submit([enc.finish()]);
    buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    let _ = rs.device.poll(wgpu::PollType::wait_indefinitely());
    let Ok(data) = buf.slice(..).get_mapped_range() else { return };
    let mut px = Vec::with_capacity((size[0] * size[1] * 4) as usize);
    for y in 0..size[1] as usize {
        px.extend_from_slice(&data[y * bpr as usize..y * bpr as usize + size[0] as usize * 4]);
    }
    if let Some(img) = image::RgbaImage::from_raw(size[0], size[1], px) {
        let _ = img.save(path);
    }
}

impl Display {
    pub fn new() -> Display {
        Display { tex: None, id: None, last: 0, label: String::new(), dumped: 0 }
    }

    /// Show `frame` (a texture view of `size`); `key` identifies it so an unchanged frame isn't
    /// drawn again.
    pub fn show(&mut self, rs: &RenderState, blit: &Blitter, key: usize, view: &wgpu::TextureView, size: [u32; 2]) -> MonitorImage {
        let same_size = self.tex.as_ref().map(|t| t.2 == size).unwrap_or(false);
        if !same_size {
            let t = rs.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("razor monitor display"),
                size: wgpu::Extent3d { width: size[0].max(1), height: size[1].max(1), depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let v = t.create_view(&Default::default());
            self.tex = Some((t, v, size));
            self.last = 0;
        }
        let (dtex, dst, _) = self.tex.as_ref().unwrap();
        if key != self.last || !same_size {
            blit.draw(&rs.device, &rs.queue, view, dst);
            self.last = key;
            if let Some(dir) = std::env::var_os("RAZOR_DEBUG_FRAMES") {
                self.dumped += 1;
                let path = std::path::Path::new(&dir).join(format!("{:04}_{}.png", self.dumped, self.label));
                dump(rs, dtex, size, &path);
            }
        }
        if !same_size || self.id.is_none() {
            let mut r = rs.renderer.write();
            self.id = Some(match self.id {
                Some(id) => {
                    r.update_egui_texture_from_wgpu_texture(&rs.device, dst, wgpu::FilterMode::Linear, id);
                    id
                }
                None => r.register_native_texture(&rs.device, dst, wgpu::FilterMode::Linear),
            });
        }
        MonitorImage { texture: self.id.unwrap(), size }
    }
}

fn key_of(p: &Presented<GpuFrame>) -> usize {
    Arc::as_ptr(&p.frame.0) as usize
}

/// `MonitorSource` for the program monitor and the source monitor, on `Runtime`.
pub struct EngineMonitor {
    pub rt: Arc<Runtime<GpuFrame>>,
    rs: RenderState,
    ctx: egui::Context,
    blit: Blitter,
    program: Display,
    source: Display,
    seq: Option<SequenceId>,
    source_media: Option<MediaId>,
    program_asked: Option<Time>,
    source_asked: Option<Time>,
    playing: bool,
    engine_started: bool,
    source_playing: bool,
    source_started: bool,
    /// Engine counters, audio underruns and skips, decoded source frames and the time at the
    /// last `report`, per monitor.
    reported: [Option<(Stats, u64, u64, u64, std::time::Instant)>; 2],
    gpu_name: String,
    /// Gets the program frame on screen, for scopes and stills.
    pub shown_out: Option<Arc<parking_lot::Mutex<Option<Presented<GpuFrame>>>>>,
}

impl EngineMonitor {
    pub fn new(rt: Arc<Runtime<GpuFrame>>, rs: RenderState, ctx: egui::Context, gpu_name: String) -> EngineMonitor {
        let blit = Blitter::new(&rs.device);
        EngineMonitor {
            rt,
            rs,
            ctx,
            blit,
            program: Display::new(),
            source: Display::new(),
            seq: None,
            source_media: None,
            program_asked: None,
            source_asked: None,
            playing: false,
            engine_started: false,
            source_playing: false,
            source_started: false,
            reported: [None, None],
            gpu_name,
            shown_out: None,
        }
    }

    fn press(&self, key: ShuttleKey) {
        self.rt.shuttle(key, true);
        self.rt.shuttle(key, false);
    }
}

impl MonitorSource for EngineMonitor {
    fn name(&self) -> String {
        format!("razor-engine with razor-render on {}", self.gpu_name)
    }

    fn frame(&mut self, req: &FrameRequest) -> Option<MonitorImage> {
        match req.media {
            None => {
                if self.seq != Some(req.seq) {
                    self.seq = Some(req.seq);
                    self.rt.set_sequence(req.seq);
                    self.program_asked = None;
                }
                let playing = self.rt.is_playing();
                if !playing && !self.playing && self.program_asked != Some(req.time) {
                    self.rt.seek(req.time);
                    self.program_asked = Some(req.time);
                }
                let latest = self.rt.latest();
                let Some(p) = latest else {
                    self.ctx.request_repaint_after(std::time::Duration::from_millis(16));
                    return None;
                };
                if !playing && p.time != req.time {
                    // The exact frame is still being drawn; look again shortly.
                    self.ctx.request_repaint_after(std::time::Duration::from_millis(16));
                }
                let size = [p.frame.width, p.frame.height];
                self.program.label = format!("t{:.3}_r{}_{}x{}", p.time.secs(), p.revision, size[0], size[1]);
                let img = self.program.show(&self.rs, &self.blit, key_of(&p), &p.frame.view, size);
                if let Some(o) = &self.shown_out {
                    *o.lock() = Some(p);
                }
                Some(img)
            }
            Some(m) => {
                let eng = self.rt.source()?;
                if self.source_media != Some(m) {
                    self.source_media = Some(m);
                    self.rt.set_source(m);
                    self.source_asked = None;
                }
                // While the source plays the engine moves on its own (the shell follows its
                // clock); seeking it to the shell's time every frame would restart it.
                let playing = eng.is_playing();
                if !playing && !self.source_playing && self.source_asked != Some(req.time) {
                    eng.seek(req.time);
                    self.source_asked = Some(req.time);
                }
                let p = eng.latest();
                let Some(p) = p else {
                    self.ctx.request_repaint_after(std::time::Duration::from_millis(16));
                    return None;
                };
                if !playing && p.time != req.time {
                    self.ctx.request_repaint_after(std::time::Duration::from_millis(16));
                }
                let size = [p.frame.width, p.frame.height];
                Some(self.source.show(&self.rs, &self.blit, key_of(&p), &p.frame.view, size))
            }
        }
    }

    fn clock(&mut self) -> Option<(Time, bool)> {
        if !self.playing {
            return None;
        }
        if self.rt.is_playing() {
            self.engine_started = true;
            return Some((self.rt.playhead(), true));
        }
        // The engine stopped on its own (end of the sequence): report its playhead and that
        // it stopped, so the shell stops too. Before it has started (the play command is still
        // on its way) the shell keeps time.
        if self.engine_started {
            self.playing = false;
            self.engine_started = false;
            self.program_asked = None;
            return Some((self.rt.playhead(), false));
        }
        None
    }

    fn source_clock(&mut self) -> Option<(Time, bool)> {
        if !self.source_playing {
            return None;
        }
        let eng = self.rt.source()?;
        if eng.is_playing() {
            self.source_started = true;
            return Some((eng.playhead(), true));
        }
        if self.source_started {
            self.source_playing = false;
            self.source_started = false;
            let t = eng.playhead();
            self.source_asked = Some(t);
            return Some((t, false));
        }
        None
    }

    fn source_transport(&mut self, cmd: Transport) {
        match cmd {
            Transport::Play { .. } => {
                // The runtime pauses the program engine; the shell pauses its side.
                self.playing = false;
                self.engine_started = false;
                self.source_playing = true;
                self.source_started = false;
                self.rt.play_source();
            }
            Transport::Pause => {
                self.source_playing = false;
                self.source_started = false;
                self.rt.pause_source();
                self.source_asked = None;
            }
            Transport::Seek(t) => {
                self.rt.seek_source(t);
                self.source_asked = Some(t);
            }
        }
    }

    fn report(&mut self, source: bool) -> Option<String> {
        let eng = if source { self.rt.source()? } else { self.rt.program() };
        let st = eng.stats();
        let status = self.rt.program_audio().map(|a| a.output().status()).unwrap_or_default();
        let decoded = self.rt.decode().pool().decoded();
        // Which files playback reads: proxies that are done, or the originals.
        let files = self.rt.project().map(|p| {
            let n = p.media.len();
            let px = p.media.iter().filter(|m| razor_engine::choose_file(&p, m).is_some_and(|c| c.proxy)).count();
            format!("{px} of {n} media from proxies")
        });
        let now = std::time::Instant::now();
        let slot = &mut self.reported[source as usize];
        let line = slot.as_ref().map(|(s0, u0, k0, d0, t0)| {
            let secs = now.duration_since(*t0).as_secs_f64().max(1e-3);
            let presented = st.presented - s0.presented;
            format!(
                "{} frames presented in {secs:.2} s ({:.1} fps), {} dropped, audio underruns {}, audio skips {}, {} source frames decoded, {}, decode {:.1} ms, render {:.1} ms, latency {:.1} ms, lookahead {}, preview scale {:.2} ({} auto steps), clock {:?}, audio on {}",
                presented,
                presented as f64 / secs,
                st.dropped - s0.dropped,
                status.underruns - u0,
                status.skips - k0,
                decoded - d0,
                files.clone().unwrap_or_default(),
                st.decode_ms,
                st.render_ms,
                st.latency_ms,
                st.lookahead,
                st.preview_scale,
                st.scale_steps - s0.scale_steps,
                st.clock,
                if self.rt.source_has_audio() { "source" } else { "program" },
            )
        });
        *slot = Some((st, status.underruns, status.skips, decoded, now));
        line
    }

    fn transport(&mut self, cmd: Transport) {
        match cmd {
            Transport::Play { speed } => {
                self.playing = true;
                self.engine_started = false;
                self.source_playing = false;
                self.source_started = false;
                // One monitor plays at a time (rt.play does this too; shuttle doesn't).
                self.rt.pause_source();
                if (speed - 1.0).abs() < 1e-6 {
                    self.rt.play();
                    return;
                }
                // J/K/L on the engine: from a stop, each L press doubles forward speed (1, 2,
                // 4, 8) and each J does the same in reverse.
                self.rt.pause();
                let key = if speed < 0.0 { ShuttleKey::J } else { ShuttleKey::L };
                let presses = (speed.abs().max(1.0).log2().round() as i32 + 1).clamp(1, 4);
                for _ in 0..presses {
                    self.press(key);
                }
            }
            Transport::Pause => {
                self.playing = false;
                self.rt.pause();
                self.program_asked = None;
            }
            Transport::Seek(t) => {
                self.rt.seek(t);
                self.program_asked = Some(t);
            }
        }
    }
}
