//! razor-render for export, the Ask AI `look` tool and stills: `Offline` decodes synchronously
//! on its caller's thread, uploads with `Upload` and draws with a `Renderer` that has every
//! razor-fx, razor-fx-extra and razor-color pass. (Playback uses razor-runtime's `GpuCompositor`, the same
//! renderer behind the engine.)

use razor_audio::AudioProvider;
use razor_core::{AudioGraph, ItemId, Layer, LayerSource, MediaId, MediaKind, Project, SequenceId, Time, TimeRange};
use razor_gpu::{Frame, Gpu};
use razor_media::{DecoderOptions, PixelLayout, RgbaConverter, VideoDecoder, VideoFrame};
use razor_render::{ColorMatrix, CpuFrame, FrameSources, PixelFormat, Renderer, Rotation, Transfer, Uploader};
use razor_runtime::MediaAudio;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// A renderer with every effect, transition and generator registered.
pub fn new_renderer(gpu: &Gpu) -> Renderer {
    let mut r = Renderer::new(gpu);
    r.add_video_passes(razor_fx::passes(gpu));
    r.add_video_passes(razor_color::passes(gpu));
    r.add_transitions(razor_fx::transitions(gpu));
    r.add_generators(razor_fx::generators(gpu));
    r.add_video_passes(razor_fx_extra::passes(gpu));
    r.add_transitions(razor_fx_extra::transitions(gpu));
    r.add_generators(razor_fx_extra::generators(gpu));
    r
}

/// razor-media's frame as razor-render's `CpuFrame`, field for field (no copy). None for
/// layouts the uploader doesn't take (12-bit, 16-bit gray); those go through `RgbaConverter`.
pub fn cpu_frame(f: &VideoFrame) -> Option<CpuFrame<'_>> {
    let format = match (f.layout, f.bit_depth) {
        (PixelLayout::Yuv420p, _) => PixelFormat::Yuv420p,
        (PixelLayout::Yuv422p, _) => PixelFormat::Yuv422p,
        (PixelLayout::Yuv444p, _) => PixelFormat::Yuv444p,
        (PixelLayout::Yuv420p16, 10) => PixelFormat::Yuv420p10,
        (PixelLayout::Yuv422p16, 10) => PixelFormat::Yuv422p10,
        (PixelLayout::Yuv444p16, 10) => PixelFormat::Yuv444p10,
        (PixelLayout::Nv12, _) => PixelFormat::Nv12,
        (PixelLayout::P010, _) => PixelFormat::P010,
        (PixelLayout::Rgba, _) => PixelFormat::Rgba,
        (PixelLayout::Bgra, _) => PixelFormat::Bgra,
        (PixelLayout::Gray, _) => PixelFormat::Gray,
        _ => return None,
    };
    let mut planes: [&[u8]; 3] = [&[], &[], &[]];
    let mut strides = [0usize; 3];
    for i in 0..f.plane_count().min(3) {
        let p = f.plane(i);
        planes[i] = p.data;
        strides[i] = p.stride;
    }
    Some(CpuFrame {
        format,
        width: f.width,
        height: f.height,
        planes,
        strides,
        matrix: match f.color.matrix {
            razor_media::Matrix::Bt601 => ColorMatrix::Bt601,
            razor_media::Matrix::Bt2020Ncl => ColorMatrix::Bt2020,
            _ => ColorMatrix::Bt709,
        },
        full_range: f.color.full_range,
        transfer: match f.color.transfer {
            razor_media::Transfer::Hlg => Transfer::Hlg,
            razor_media::Transfer::Pq => Transfer::Pq,
            _ => Transfer::Sdr,
        },
        rotation: Rotation::from_degrees(f.rotation),
    })
}

/// Uploads decoded frames into the renderer's pooled media textures.
#[derive(Default)]
pub struct Upload {
    up: Option<Uploader>,
    conv: RgbaConverter,
}

impl Upload {
    /// The upright frame on the GPU. Give it back with `Renderer::recycle` once drawn.
    pub fn frame(&mut self, r: &mut Renderer, v: &VideoFrame) -> anyhow::Result<Frame> {
        let gpu = r.gpu().clone();
        let up = self.up.get_or_insert_with(|| Uploader::new(&gpu));
        if let Some(cf) = cpu_frame(v) {
            let (w, h) = cf.display_size();
            let out = r.media_frame(w, h, Uploader::target_format(&cf));
            up.upload_into(&gpu, &cf, &out)?;
            return Ok(out);
        }
        let (w, h) = v.display_size();
        let img = self.conv.convert(v, w, h)?;
        let cf = CpuFrame::rgba(w, h, img.as_raw());
        let out = r.media_frame(w, h, Uploader::target_format(&cf));
        up.upload_into(&gpu, &cf, &out)?;
        Ok(out)
    }
}

/// Uploaded layer frames for one composite.
#[derive(Default)]
struct Uploaded(Vec<(MediaId, Time, Frame)>);

impl FrameSources for Uploaded {
    fn frame(&self, media: MediaId, time: Time) -> Option<&Frame> {
        self.0.iter().find(|(m, t, _)| *m == media && *t == time).map(|e| &e.2)
    }
}

impl Uploaded {
    fn recycle(&mut self, r: &mut Renderer) {
        for (_, _, f) in self.0.drain(..) {
            r.recycle(f);
        }
    }
}

/// Every media layer in a graph (nested sequences and both sides of transitions too).
pub fn graph_media(layers: &[Layer], out: &mut Vec<(MediaId, Time)>) {
    for l in layers {
        layer_media(l, out);
    }
}

fn layer_media(l: &Layer, out: &mut Vec<(MediaId, Time)>) {
    match &l.source {
        LayerSource::Media { media, time, .. } => {
            if !out.contains(&(*media, *time)) {
                out.push((*media, *time));
            }
        }
        LayerSource::Nested { graph } => graph_media(&graph.layers, out),
        LayerSource::Transition { from, to, .. } => {
            for side in [from, to].into_iter().flatten() {
                layer_media(side, out);
            }
        }
        _ => {}
    }
}

struct Dec {
    dec: VideoDecoder,
    last: Option<VideoFrame>,
    still: bool,
}

/// Synchronous decode and render of any sequence frame (export, the AI `look` tool, stills).
/// Blocks: run it on a worker thread.
pub struct Offline {
    r: Renderer,
    up: Upload,
    decs: HashMap<MediaId, Option<Dec>>,
    pub project: Arc<Project>,
    pub seq: SequenceId,
}

impl Offline {
    pub fn new(gpu: &Gpu, project: Arc<Project>, seq: SequenceId) -> Offline {
        Offline { r: new_renderer(gpu), up: Upload::default(), decs: HashMap::new(), project, seq }
    }

    /// Point at a newer revision of the project. Decoders stay open.
    pub fn set_project(&mut self, p: Arc<Project>, seq: SequenceId) {
        self.project = p;
        self.seq = seq;
    }

    fn decode(&mut self, media: MediaId, t: Time) -> Option<VideoFrame> {
        let project = self.project.clone();
        let slot = self.decs.entry(media).or_insert_with(|| {
            let m = project.media(media)?;
            match VideoDecoder::open(Path::new(&m.path), &DecoderOptions::default()) {
                Ok(dec) => Some(Dec { dec, last: None, still: m.info.kind == MediaKind::Image }),
                Err(e) => {
                    eprintln!("Razor: can't decode {}: {e}", m.path);
                    None
                }
            }
        });
        let d = slot.as_mut()?;
        match frame_at(d, t) {
            Ok(f) => Some(f),
            Err(e) => {
                eprintln!("Razor: decode at {:.3}s failed: {e}", t.secs());
                None
            }
        }
    }

    /// The sequence frame at `t`, drawn at `w` x `h`. Recycle it with `recycle`.
    pub fn render(&mut self, t: Time, w: u32, h: u32) -> anyhow::Result<Frame> {
        let graph = razor_core::resolve_frame(&self.project, self.seq, t).ok_or_else(|| anyhow::anyhow!("no sequence frame at {:.3}s", t.secs()))?;
        self.render_graph(graph, w, h)
    }

    /// One clip drawn alone at timeline time `t` on a transparent canvas, as straight RGBA8.
    /// `graded` keeps its color effects; without it they are off, and so is its opacity (the
    /// picture its Basic Correction gets). For Auto Color and Match Color.
    pub fn clip_rgba(&mut self, item: ItemId, t: Time, w: u32, h: u32, graded: bool) -> anyhow::Result<Vec<u8>> {
        let mut graph = razor_core::resolve_frame(&self.project, self.seq, t).ok_or_else(|| anyhow::anyhow!("no sequence frame at {:.3}s", t.secs()))?;
        graph.layers.retain(|l| l.item == item);
        let Some(layer) = graph.layers.first_mut() else { anyhow::bail!("{item} isn't drawn at {:.3}s", t.secs()) };
        if !graded {
            layer.effects.retain(|e| e.kind != "razor.opacity" && razor_core::registry::get(&e.kind).map(|d| d.category != razor_core::registry::Category::Color).unwrap_or(true));
        }
        graph.captions.clear();
        graph.background = razor_core::Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
        let f = self.render_graph(graph, w, h)?;
        let px = self.r.read_rgba8(&f);
        self.r.recycle(f);
        px
    }

    /// A media frame at source time `t` as decoded and uploaded (upright, in the working
    /// space), straight RGBA8 scaled down to at most `max_w` wide. Returns (w, h, pixels).
    pub fn media_rgba(&mut self, media: MediaId, t: Time, max_w: u32) -> anyhow::Result<(u32, u32, Vec<u8>)> {
        let v = self.decode(media, t).ok_or_else(|| anyhow::anyhow!("can't decode {media} at {:.3}s", t.secs()))?;
        let f = self.up.frame(&mut self.r, &v)?;
        let (w, h) = (f.width, f.height);
        let px = self.r.read_rgba8(&f);
        self.r.recycle(f);
        Ok(shrink_rgba(&px?, w, h, max_w))
    }

    fn render_graph(&mut self, graph: razor_core::FrameGraph, w: u32, h: u32) -> anyhow::Result<Frame> {
        let mut want = Vec::new();
        graph_media(&graph.layers, &mut want);
        let mut src = Uploaded::default();
        for (m, mt) in want {
            if let Some(v) = self.decode(m, mt) {
                match self.up.frame(&mut self.r, &v) {
                    Ok(f) => src.0.push((m, mt, f)),
                    Err(e) => eprintln!("Razor: upload failed: {e}"),
                }
            }
        }
        let scale = w as f32 / graph.width.max(1) as f32;
        let out = self.r.render(&graph, &src, w, h, scale);
        src.recycle(&mut self.r);
        out
    }

    /// Straight-alpha RGBA8 of the frame at `t`.
    pub fn rgba(&mut self, t: Time, w: u32, h: u32) -> anyhow::Result<Vec<u8>> {
        let f = self.render(t, w, h)?;
        let px = self.r.read_rgba8(&f);
        self.r.recycle(f);
        px
    }

    /// Output size for a frame `width` pixels wide (height follows the canvas).
    pub fn size_for_width(&self, width: u32) -> (u32, u32) {
        let s = self.project.sequence(self.seq).map(|s| (s.settings.width, s.settings.height)).unwrap_or((1920, 1080));
        let w = width.clamp(16, s.0.max(16));
        let h = ((w as f64 * s.1 as f64 / s.0.max(1) as f64).round() as u32).max(1);
        (w, h)
    }
}

/// Box-filter RGBA8 down to at most `max_w` wide (aspect kept). Returns (w, h, pixels).
pub fn shrink_rgba(px: &[u8], w: u32, h: u32, max_w: u32) -> (u32, u32, Vec<u8>) {
    if w <= max_w || w == 0 || h == 0 {
        return (w, h, px.to_vec());
    }
    let k = w.div_ceil(max_w).max(1);
    let (ow, oh) = (w / k, (h / k).max(1));
    let mut out = vec![0u8; (ow * oh * 4) as usize];
    for y in 0..oh {
        for x in 0..ow {
            let mut acc = [0u32; 4];
            for dy in 0..k {
                for dx in 0..k {
                    let o = (((y * k + dy) * w + x * k + dx) * 4) as usize;
                    for c in 0..4 {
                        acc[c] += px[o + c] as u32;
                    }
                }
            }
            let o = ((y * ow + x) * 4) as usize;
            for c in 0..4 {
                out[o + c] = (acc[c] / (k * k)) as u8;
            }
        }
    }
    (ow, oh, out)
}

fn frame_at(d: &mut Dec, t: Time) -> anyhow::Result<VideoFrame> {
    if let Some(f) = &d.last {
        if d.still || (f.pts <= t && t < f.pts + f.duration) {
            return Ok(f.clone());
        }
        if t > f.pts && t - f.pts < Time::from_secs(2.0) {
            loop {
                match d.dec.next_frame()? {
                    Some(n) => {
                        let covers = t < n.pts + n.duration;
                        d.last = Some(n.clone());
                        if covers {
                            return Ok(n);
                        }
                    }
                    None => return Ok(d.last.clone().expect("a frame was decoded")),
                }
            }
        }
    }
    let f = d.dec.seek_to(t)?;
    d.last = Some(f.clone());
    Ok(f)
}

/// razor-export's frame renderer on top of `Offline`.
pub struct ExportFrames(pub Offline);

impl razor_export::FrameRenderer for ExportFrames {
    fn render(&mut self, time: Time, target: &mut razor_export::FrameTarget<'_>) -> anyhow::Result<()> {
        let (w, h) = (target.width, target.height);
        let px = self.0.rgba(time, w, h)?;
        let row = w as usize * 4;
        for y in 0..h {
            target.row_mut(y).copy_from_slice(&px[y as usize * row..(y as usize + 1) * row]);
        }
        Ok(())
    }
}

/// razor-export's audio renderer: the sequence mix through razor-audio's offline mixer.
pub struct ExportAudio {
    graph: AudioGraph,
    provider: Arc<MediaAudio>,
}

impl ExportAudio {
    /// `ai_cache`: where razor-enhance keeps rendered Enhance Speech and Isolate Voice audio
    /// (the project cache), so the export has the processed sound playback has. Blocks not
    /// rendered yet export as the original.
    pub fn new(project: Arc<Project>, seq: SequenceId, ai_cache: Option<&Path>) -> Option<ExportAudio> {
        let graph = razor_core::resolve_audio(&project, seq, TimeRange::new(Time::ZERO, Time::MAX))?;
        let provider = MediaAudio::new();
        if let Some(dir) = ai_cache {
            provider.set_ai_audio_cache(dir);
        }
        provider.set_project(project);
        Some(ExportAudio { graph, provider })
    }
}

impl razor_export::AudioRenderer for ExportAudio {
    fn sample_rate(&self) -> u32 {
        self.graph.sample_rate
    }
    fn channels(&self) -> u16 {
        self.graph.channels.clamp(1, 2)
    }
    fn render(&mut self, start: i64, out: &mut [f32]) -> anyhow::Result<()> {
        let ch = self.channels() as usize;
        let n = (out.len() / ch) as i64;
        let sr = self.graph.sample_rate;
        let range = TimeRange::new(Time::from_samples(start, sr), Time::from_samples(start + n, sr));
        let v = razor_audio::render_offline(&self.graph, range, &*self.provider as &dyn AudioProvider);
        let k = v.len().min(out.len());
        out[..k].copy_from_slice(&v[..k]);
        out[k..].fill(0.0);
        Ok(())
    }
}
