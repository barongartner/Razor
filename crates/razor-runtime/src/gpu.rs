//! `GpuCompositor`: razor-render's `Renderer` behind razor-engine's `Compositor`.
//!
//! Per sequence frame: every decoded media frame in the `FrameSet` is uploaded with
//! razor-render's `Uploader` into a pooled media texture (`Rgba8Unorm` for 8-bit SDR,
//! `FRAME_FORMAT` for 10-bit and HDR; the uploader turns it upright and tone maps HLG/PQ), the
//! graph is drawn with `Renderer::render_into` into an output texture, and the media textures go
//! back to the renderer's pool.
//!
//! Output frames come from a ring here: a `GpuFrame` returns its texture to the compositor
//! when the engine (cache, screen, previews) drops the last handle, so steady playback
//! allocates no textures.
//!
//! At most `MAX_IN_FLIGHT` frames are queued on the GPU: rendering waits for older frames to
//! finish, so a slow GPU shows up as render time (and dropped frames) instead of an ever
//! growing queue.
//!
//! Effects, transitions and generators: razor-fx's and razor-color's passes are registered.

use crate::cpu::scaled_size;
use crate::decode::MediaFrame;
use crate::handle::{FrameBytes, Shared};
use crossbeam_channel::{Receiver, Sender, unbounded};
use razor_core::{FrameGraph, MediaId, Time};
use razor_engine::{Compositor, DecodedFrame, FrameSet, LayerFrame};
use razor_gpu::{FRAME_FORMAT, FRAME_USAGE, Frame, Gpu, wgpu};
use razor_media::{Matrix, PixelLayout, RgbaConverter, VideoFrame};
use razor_render::{ColorMatrix, FrameSources, PixelFormat, Renderer, Rotation, Transfer, Uploader};
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::ops::Deref;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// GPU frames queued but not finished before rendering waits.
pub const MAX_IN_FLIGHT: usize = 2;
/// Output textures kept for reuse.
const RING: usize = 24;

/// A composited frame on the GPU. Derefs to `razor_gpu::Frame` (`FRAME_FORMAT`,
/// premultiplied, display-referred Rec.709). Its texture goes back to the compositor's ring
/// when the last handle drops.
pub struct GpuTexture {
    frame: Option<Frame>,
    back: Sender<Frame>,
}

impl Deref for GpuTexture {
    type Target = Frame;
    fn deref(&self) -> &Frame {
        self.frame.as_ref().expect("frame until dropped")
    }
}

impl Drop for GpuTexture {
    fn drop(&mut self) {
        if let Some(f) = self.frame.take() {
            let _ = self.back.send(f);
        }
    }
}

impl std::fmt::Debug for GpuTexture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GpuTexture({}x{})", self.width, self.height)
    }
}

impl FrameBytes for GpuTexture {
    fn frame_bytes(&self) -> usize {
        self.width as usize * self.height as usize * 8
    }
}

/// What razor-render's compositor hands the engine.
pub type GpuFrame = Shared<GpuTexture>;

/// Timings since the compositor started (the engine's `Stats::render_ms` covers the whole
/// call, waits included).
#[derive(Clone, Debug, Default)]
pub struct GpuStats {
    pub frames: u64,
    pub uploads: u64,
    /// Uploads that went through a CPU conversion first (layouts razor-render can't take).
    pub cpu_converted: u64,
    pub upload_ms: f64,
    pub draw_ms: f64,
    /// Time spent waiting for the GPU to finish older frames.
    pub wait_ms: f64,
}

/// razor-media's frame as razor-render's upload description, or None when razor-render has
/// no matching layout (12 and 16-bit planar, 16-bit gray): those convert on the CPU.
pub fn render_frame(v: &VideoFrame) -> Option<razor_render::CpuFrame<'_>> {
    let format = match v.layout {
        PixelLayout::Yuv420p => PixelFormat::Yuv420p,
        PixelLayout::Yuv422p => PixelFormat::Yuv422p,
        PixelLayout::Yuv444p => PixelFormat::Yuv444p,
        PixelLayout::Yuv420p16 if v.bit_depth == 10 => PixelFormat::Yuv420p10,
        PixelLayout::Yuv422p16 if v.bit_depth == 10 => PixelFormat::Yuv422p10,
        PixelLayout::Yuv444p16 if v.bit_depth == 10 => PixelFormat::Yuv444p10,
        PixelLayout::Nv12 => PixelFormat::Nv12,
        PixelLayout::P010 => PixelFormat::P010,
        PixelLayout::Rgba => PixelFormat::Rgba,
        PixelLayout::Bgra => PixelFormat::Bgra,
        PixelLayout::Gray => PixelFormat::Gray,
        _ => return None,
    };
    let mut planes: [&[u8]; 3] = [&[], &[], &[]];
    let mut strides = [0usize; 3];
    for i in 0..v.plane_count().min(3) {
        let p = v.plane(i);
        planes[i] = p.data;
        strides[i] = p.stride;
    }
    Some(razor_render::CpuFrame {
        format,
        width: v.width,
        height: v.height,
        planes,
        strides,
        matrix: match v.color.matrix {
            Matrix::Bt601 => ColorMatrix::Bt601,
            Matrix::Bt2020Ncl => ColorMatrix::Bt2020,
            _ => ColorMatrix::Bt709,
        },
        full_range: v.color.full_range,
        transfer: match v.color.transfer {
            razor_media::Transfer::Hlg => Transfer::Hlg,
            razor_media::Transfer::Pq => Transfer::Pq,
            _ => Transfer::Sdr,
        },
        rotation: Rotation::from_degrees(v.rotation),
    })
}

struct Uploaded {
    media: MediaId,
    time: Time,
    frame: Frame,
}

struct Sources<'a> {
    list: &'a [Uploaded],
    native: &'a HashMap<MediaId, (u32, u32)>,
}

impl FrameSources for Sources<'_> {
    fn frame(&self, media: MediaId, time: Time) -> Option<&Frame> {
        self.list.iter().find(|u| u.media == media && u.time == time).map(|u| &u.frame)
    }
    fn native_size(&self, media: MediaId) -> Option<(u32, u32)> {
        self.native.get(&media).copied()
    }
}

pub struct GpuCompositor {
    gpu: Gpu,
    renderer: Renderer,
    uploader: Uploader,
    conv: RgbaConverter,
    uploaded: Vec<Uploaded>,
    native: HashMap<MediaId, (u32, u32)>,
    free: Vec<Frame>,
    back_tx: Sender<Frame>,
    back_rx: Receiver<Frame>,
    in_flight: VecDeque<wgpu::SubmissionIndex>,
    stats: Arc<Mutex<GpuStats>>,
}

impl GpuCompositor {
    /// A compositor on `gpu` with every razor-fx, razor-fx-extra and razor-color pass registered.
    pub fn new(gpu: &Gpu) -> GpuCompositor {
        let mut renderer = Renderer::new(gpu);
        renderer.add_video_passes(razor_fx::passes(gpu));
        renderer.add_video_passes(razor_color::passes(gpu));
        renderer.add_transitions(razor_fx::transitions(gpu));
        renderer.add_generators(razor_fx::generators(gpu));
        renderer.add_video_passes(razor_fx_extra::passes(gpu));
        renderer.add_transitions(razor_fx_extra::transitions(gpu));
        renderer.add_generators(razor_fx_extra::generators(gpu));
        let (back_tx, back_rx) = unbounded();
        GpuCompositor {
            gpu: gpu.clone(),
            renderer,
            uploader: Uploader::new(gpu),
            conv: RgbaConverter::new(),
            uploaded: Vec::new(),
            native: HashMap::new(),
            free: Vec::new(),
            back_tx,
            back_rx,
            in_flight: VecDeque::new(),
            stats: Arc::new(Mutex::new(GpuStats::default())),
        }
    }

    /// Live counters (readable from any thread while the compositor sits on the render thread).
    pub fn stats(&self) -> Arc<Mutex<GpuStats>> {
        self.stats.clone()
    }
    pub fn gpu(&self) -> &Gpu {
        &self.gpu
    }
    pub fn renderer(&mut self) -> &mut Renderer {
        &mut self.renderer
    }

    fn upload(&mut self, f: &MediaFrame) -> anyhow::Result<Frame> {
        let t0 = Instant::now();
        let v = &f.video;
        let out = match render_frame(v) {
            Some(cf) => {
                let (w, h) = cf.display_size();
                let out = self.renderer.media_frame(w, h, Uploader::target_format(&cf));
                self.uploader.upload_into(&self.gpu, &cf, &out)?;
                out
            }
            None => {
                let (w, h) = v.display_size();
                let img = self.conv.convert(v, w, h)?;
                let cf = razor_render::CpuFrame::rgba(w, h, img.as_raw());
                let out = self.renderer.media_frame(w, h, Uploader::target_format(&cf));
                self.uploader.upload_into(&self.gpu, &cf, &out)?;
                self.stats.lock().cpu_converted += 1;
                out
            }
        };
        let mut st = self.stats.lock();
        st.uploads += 1;
        st.upload_ms += t0.elapsed().as_secs_f64() * 1000.0;
        drop(st);
        Ok(out)
    }

    /// An output texture of this size from the ring (or a new one).
    fn output(&mut self, w: u32, h: u32) -> Frame {
        while let Ok(f) = self.back_rx.try_recv() {
            if self.free.len() < RING {
                self.free.push(f);
            }
        }
        match self.free.iter().position(|f| f.width == w && f.height == h) {
            Some(i) => self.free.swap_remove(i),
            None => Frame::with_format(&self.gpu, w, h, "razor preview frame", FRAME_FORMAT, FRAME_USAGE),
        }
    }

    fn release_uploads(&mut self) {
        for u in self.uploaded.drain(..) {
            self.renderer.recycle(u.frame);
        }
    }

    /// Mark the end of a frame's GPU work, and wait while too many frames are queued.
    fn throttle(&mut self) {
        let idx = self.gpu.queue.submit(std::iter::empty());
        self.in_flight.push_back(idx);
        while self.in_flight.len() > MAX_IN_FLIGHT {
            let oldest = self.in_flight.pop_front().unwrap();
            let t0 = Instant::now();
            let _ = self.gpu.device.poll(wgpu::PollType::Wait { submission_index: Some(oldest), timeout: Some(Duration::from_secs(2)) });
            self.stats.lock().wait_ms += t0.elapsed().as_secs_f64() * 1000.0;
        }
    }

    fn wrap(&self, frame: Frame) -> GpuFrame {
        Shared::new(GpuTexture { frame: Some(frame), back: self.back_tx.clone() })
    }

    /// Block until every frame drawn so far is finished on the GPU (tests, readback).
    pub fn finish(&mut self) {
        let _ = self.gpu.device.poll(wgpu::PollType::wait_indefinitely());
        self.in_flight.clear();
    }
}

impl Compositor for GpuCompositor {
    type Input = MediaFrame;
    type Output = GpuFrame;

    fn render(&mut self, graph: &FrameGraph, frames: &FrameSet<MediaFrame>, scale: f32) -> anyhow::Result<GpuFrame> {
        let (w, h) = scaled_size(graph.width, graph.height, scale);
        self.native.clear();
        let mut result = Ok(());
        for e in &frames.entries {
            let LayerFrame::Ready(d) = &e.frame else { continue };
            if self.uploaded.iter().any(|u| u.media == e.media && u.time == e.time) {
                continue;
            }
            if d.frame.from_proxy() {
                self.native.insert(e.media, d.frame.display_size);
            }
            match self.upload(&d.frame) {
                Ok(frame) => self.uploaded.push(Uploaded { media: e.media, time: e.time, frame }),
                // One bad frame skips its layer, never the whole picture.
                Err(err) => result = Err(err),
            }
        }
        let target = self.output(w, h);
        let t0 = Instant::now();
        let r = self.renderer.render_into(graph, &Sources { list: &self.uploaded, native: &self.native }, &target, scale);
        self.stats.lock().draw_ms += t0.elapsed().as_secs_f64() * 1000.0;
        self.release_uploads();
        if let Err(e) = r {
            self.free.push(target);
            return Err(e);
        }
        if let Err(e) = result {
            eprintln!("razor-runtime: a layer failed to upload: {e:#}");
        }
        self.throttle();
        self.stats.lock().frames += 1;
        Ok(self.wrap(target))
    }

    fn render_single(&mut self, frame: Option<&DecodedFrame<MediaFrame>>, width: u32, height: u32) -> anyhow::Result<GpuFrame> {
        let up = match frame {
            Some(d) => Some(self.upload(&d.frame)?),
            None => None,
        };
        let target = self.output(width.max(1), height.max(1));
        let t0 = Instant::now();
        let r = self.renderer.render_single_into(up.as_ref(), &target);
        self.stats.lock().draw_ms += t0.elapsed().as_secs_f64() * 1000.0;
        if let Some(u) = up {
            self.renderer.recycle(u);
        }
        if let Err(e) = r {
            self.free.push(target);
            return Err(e);
        }
        self.throttle();
        self.stats.lock().frames += 1;
        Ok(self.wrap(target))
    }
}
