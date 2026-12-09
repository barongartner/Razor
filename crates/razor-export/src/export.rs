//! Local export: render every frame and audio block, encode, mux, then verify the file.
//!
//! Rendering runs on the calling thread (the GPU renderer may not be `Send`); encoding runs on a
//! worker thread. Three frame buffers cycle between them, so the GPU draws frame k+1 while x264
//! chews on frame k, and nothing is allocated per frame.

use crate::encode::{Encoder, EncoderInfo, EncoderSetup};
use crate::loudness::{self, Gain, Normalized};
use crate::preset::{ColorTags, Container, PixFmt, Preset, RateControl, VideoCodec};
use crate::render::{AudioRenderer, FrameRenderer, FrameTarget, PixelLayout};
use crate::still;
use crate::timing::{self, Layout, SourceFormat, Timing};
use crate::verify::{self, Expected, VerifyOptions, VerifyReport};
use anyhow::{Context, Result, anyhow, bail};
use razor_core::{Rate, Time, TimeRange};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Instant;

/// Shared cancel flag. Clone it into the UI; `cancel()` stops the export at the next frame and
/// deletes the partial file.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> CancelToken {
        CancelToken::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed)
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Preparing,
    /// Copying media to the helper.
    Uploading,
    /// Waiting for another job to finish on the helper.
    Waiting,
    Rendering,
    /// Stream-copying unchanged stretches (smart rendering).
    Copying,
    Finishing,
    Verifying,
    /// Copying the result back from the helper.
    Downloading,
    Done,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub stage: Stage,
    /// Frames (or bytes while uploading/downloading, or samples for audio-only) done and total.
    pub done: u64,
    pub total: u64,
    pub elapsed_secs: f64,
    /// Frames per second over the whole run so far.
    pub fps: f64,
    pub eta_secs: Option<f64>,
}

impl Progress {
    pub fn fraction(&self) -> f64 {
        if self.total == 0 { 0.0 } else { (self.done as f64 / self.total as f64).clamp(0.0, 1.0) }
    }
}

/// Throttles progress callbacks to about 10 a second and works out the ETA.
pub struct ProgressMeter {
    start: Instant,
    last: Option<Instant>,
    pub stage: Stage,
    pub total: u64,
}

impl ProgressMeter {
    pub fn new(stage: Stage, total: u64) -> ProgressMeter {
        ProgressMeter { start: Instant::now(), last: None, stage, total }
    }
    pub fn at(&self, done: u64) -> Progress {
        let el = self.start.elapsed().as_secs_f64();
        let fps = if el > 0.0 { done as f64 / el } else { 0.0 };
        let eta = (done > 0 && el > 0.2).then(|| el * (self.total.saturating_sub(done)) as f64 / done as f64);
        Progress { stage: self.stage, done, total: self.total, elapsed_secs: el, fps, eta_secs: eta }
    }
    /// Report `done` if 100 ms passed since the last report (or `force`).
    pub fn tick(&mut self, done: u64, force: bool, f: &mut dyn FnMut(&Progress)) {
        let now = Instant::now();
        if force || self.last.map(|l| now.duration_since(l).as_millis() >= 100).unwrap_or(true) {
            self.last = Some(now);
            f(&self.at(done));
        }
    }
}

/// One export, with everything already resolved (range, sequence format).
#[derive(Clone, Debug)]
pub struct ExportRequest {
    pub preset: Preset,
    pub output: PathBuf,
    /// Sequence time range to export.
    pub range: TimeRange,
    pub source: SourceFormat,
    /// Check the file after writing it. On by default: FFmpeg-style tools exit 0 on broken
    /// output, so a file isn't trusted until frames have been decoded and compared.
    pub verify: Option<VerifyOptions>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SmartStats {
    /// Frames stream-copied from sources and frames encoded.
    pub copied_frames: u64,
    pub encoded_frames: u64,
    pub segments: usize,
    /// Why smart rendering fell back to a full encode, when it did.
    pub fallback: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExportReport {
    pub output: String,
    pub preset: String,
    pub frames: u64,
    pub samples: u64,
    pub duration_secs: f64,
    pub elapsed_secs: f64,
    pub width: u32,
    pub height: u32,
    pub encoders: EncoderInfo,
    /// Extra files written (PNG sequence frames, SRT sidecars).
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub verify: Option<VerifyReport>,
    #[serde(default)]
    pub smart: Option<SmartStats>,
    /// Ran on the render helper.
    #[serde(default)]
    pub helper: bool,
    /// Where the time went.
    #[serde(default)]
    pub times: StageTimes,
    /// Loudness normalization, when the preset asked for it.
    #[serde(default)]
    pub loudness: Option<Normalized>,
    /// Encoded in two passes.
    #[serde(default)]
    pub two_pass: bool,
}

/// Where an export's time went, in seconds (0 for a stage that didn't run). Rendering and
/// encoding run on two threads at once, so `render_video + render_audio` and `encode` can each
/// come close to `pipeline`; whichever is close to it is the bottleneck.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StageTimes {
    /// Sending media to the helper.
    pub upload: f64,
    /// Waiting for the helper's lock (other jobs) and razor-cli starting up.
    pub wait: f64,
    /// Inside the frame renderer (decode and composite).
    pub render_video: f64,
    /// Inside the audio renderer (decode and mix).
    pub render_audio: f64,
    /// Inside the encoders and the muxer, on the encode thread.
    pub encode: f64,
    /// Wall time of the render and encode loop.
    pub pipeline: f64,
    /// Decoding and comparing frames of the written file.
    pub verify: f64,
    /// Copying the result back from the helper.
    pub download: f64,
    /// Probing the copy that came back (helper exports).
    pub local_verify: f64,
}

/// Pick the pixel layout to ask the renderer for: NV12 for 8-bit 4:2:0 outputs when the
/// renderer can convert on the GPU (fastest readback), 16-bit for 10-bit outputs, else RGBA8.
pub fn render_layout(preset: &Preset, renderer: &dyn FrameRenderer) -> PixelLayout {
    let Some(v) = preset.video.as_ref() else { return PixelLayout::Rgba8 };
    if v.pix_fmt == PixFmt::Yuv420p && renderer.supports(PixelLayout::Nv12) {
        return PixelLayout::Nv12;
    }
    if v.pix_fmt.bit_depth() > 8 && renderer.supports(PixelLayout::Rgba16) { PixelLayout::Rgba16 } else { PixelLayout::Rgba8 }
}

/// A frame buffer laid out for one export (letterbox bars or crop margin included).
pub struct FrameSlot {
    pub buf: Vec<u8>,
    pub stride: usize,
    /// Byte offsets of the output-sized region the encoder reads: the first plane, and the U,V
    /// plane for NV12.
    pub enc_offset: usize,
    pub enc_uv_offset: usize,
    /// Byte offset where the renderer draws, and its U,V plane relative to that.
    pub render_offset: usize,
    pub render_uv_offset: usize,
    pub layout: PixelLayout,
    pub geom: Layout,
    pub color: ColorTags,
}

impl FrameSlot {
    pub fn new(geom: Layout, layout: PixelLayout) -> FrameSlot {
        FrameSlot::with_color(geom, layout, ColorTags::default())
    }

    /// `color` is what NV12 frames are converted with (the output's tags).
    pub fn with_color(mut geom: Layout, layout: PixelLayout, color: ColorTags) -> FrameSlot {
        let nv12 = layout == PixelLayout::Nv12;
        if nv12 {
            // 4:2:0 needs even sizes and offsets everywhere.
            geom.render_w &= !1;
            geom.render_h &= !1;
            if geom.crop {
                geom.offset_x = ((geom.render_w - geom.out_w) / 2) & !1;
                geom.offset_y = ((geom.render_h - geom.out_h) / 2) & !1;
            } else {
                geom.offset_x &= !1;
                geom.offset_y &= !1;
            }
        }
        let bpp = layout.bytes_per_pixel();
        let (bw, bh) = if geom.crop { (geom.render_w, geom.render_h) } else { (geom.out_w, geom.out_h) };
        let stride = bw as usize * bpp;
        let y_size = stride * bh as usize;
        let size = if nv12 { y_size + stride * (bh as usize / 2) } else { y_size };
        let mut slot = FrameSlot {
            buf: vec![0; size],
            stride,
            enc_offset: 0,
            enc_uv_offset: if nv12 { y_size } else { 0 },
            render_offset: 0,
            render_uv_offset: if nv12 { y_size } else { 0 },
            layout,
            geom,
            color,
        };
        let (ox, oy) = (geom.offset_x as usize, geom.offset_y as usize);
        let off = oy * stride + ox * bpp;
        let uv_off = y_size + oy / 2 * stride + ox;
        if geom.crop {
            slot.enc_offset = off;
            slot.enc_uv_offset = uv_off;
        } else {
            slot.render_offset = off;
            slot.render_uv_offset = if nv12 { uv_off - off } else { 0 };
            if geom.render_w != geom.out_w || geom.render_h != geom.out_h {
                // Letterbox bars: opaque black, drawn once; the renderer never touches them.
                let mut t = FrameTarget {
                    width: geom.out_w,
                    height: geom.out_h,
                    stride,
                    layout,
                    data: &mut slot.buf,
                    uv_offset: y_size,
                    color,
                };
                t.fill([0, 0, 0, 255]);
            }
        }
        slot
    }

    pub fn target(&mut self) -> FrameTarget<'_> {
        FrameTarget {
            width: self.geom.render_w,
            height: self.geom.render_h,
            stride: self.stride,
            layout: self.layout,
            data: &mut self.buf[self.render_offset..],
            uv_offset: self.render_uv_offset,
            color: self.color,
        }
    }

    /// Plane offsets for the encoder.
    pub fn enc_offsets(&self) -> [usize; 2] {
        [self.enc_offset, self.enc_uv_offset]
    }

    /// One pixel of the output-sized picture as 8-bit RGBA (for verification).
    pub fn out_pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let bpp = self.layout.bytes_per_pixel();
        let i = self.enc_offset + y as usize * self.stride + x as usize * bpp;
        match self.layout {
            PixelLayout::Rgba8 => [self.buf[i], self.buf[i + 1], self.buf[i + 2], self.buf[i + 3]],
            PixelLayout::Rgba16 => {
                let c = |k: usize| (u16::from_le_bytes([self.buf[i + 2 * k], self.buf[i + 2 * k + 1]]) as u32 * 255 + 32767) / 65535;
                [c(0) as u8, c(1) as u8, c(2) as u8, c(3) as u8]
            }
            PixelLayout::Nv12 => {
                let j = self.enc_uv_offset + (y / 2) as usize * self.stride + (x / 2 * 2) as usize;
                let [r, g, b] = crate::render::yuv_to_rgb([self.buf[i], self.buf[j], self.buf[j + 1]], self.color);
                [r, g, b, 255]
            }
        }
    }
}

struct Work {
    frame: Option<FrameSlot>,
    audio: Vec<f32>,
    audio_len: usize,
}

/// What a finished export needs to know for verification.
pub(crate) fn expected_for(req: &ExportRequest, geom: Option<Layout>, rate: Rate, timing: &Timing, audio_ch: Option<u16>) -> Expected {
    let p = &req.preset;
    Expected {
        container: p.container,
        geom,
        rate,
        timing: *timing,
        has_audio: p.audio.is_some() && audio_ch.is_some(),
        // Same rule the encoder uses: the preset's channel count, else the sequence's.
        channels: p.audio.as_ref().and_then(|a| a.channels).unwrap_or(req.source.channels),
        sample_rate: timing.sample_rate,
    }
}

/// Export `req` with the given renderers. `video` is required when the preset has a picture,
/// `audio` is optional (no audio renderer = no audio stream).
pub fn export(
    req: &ExportRequest,
    mut video: Option<&mut (dyn FrameRenderer + '_)>,
    mut audio: Option<&mut (dyn AudioRenderer + '_)>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(&Progress),
) -> Result<ExportReport> {
    let start = Instant::now();
    let p = &req.preset;
    p.validate()?;
    if req.range.is_empty() {
        bail!("the export range is empty");
    }
    if let Some(dir) = req.output.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    progress(&ProgressMeter::new(Stage::Preparing, 0).at(0));
    let geom_rate = timing::output_layout(p, &req.source);
    let has_video = p.video.is_some();
    if has_video && video.is_none() {
        bail!("{} needs a frame renderer", p.name);
    }
    if p.container.is_image() {
        let (geom, rate) = geom_rate.unwrap();
        let r = video.as_deref_mut().unwrap();
        let mut report = still::export_images(req, geom, rate, r, cancel, progress)?;
        report.elapsed_secs = start.elapsed().as_secs_f64();
        return Ok(report);
    }
    let out_rate = geom_rate.map(|g| g.1).unwrap_or(req.source.rate);
    let out_sr = p.audio.as_ref().map(|a| a.output_rate(req.source.sample_rate)).unwrap_or(req.source.sample_rate);
    let timing = Timing::new(req.range, out_rate, out_sr, has_video);
    let layout = video.as_deref().map(|r| render_layout(p, r)).unwrap_or(PixelLayout::Rgba8);
    let audio_in = if p.audio.is_some() { audio.as_deref().map(|a| (a.sample_rate(), a.channels())) } else { None };
    if !has_video && audio_in.is_none() {
        bail!("{} is audio only and there's no audio renderer", p.name);
    }
    let geom = geom_rate.map(|g| g.0);

    // Loudness normalization: measure the whole range first, then encode with one gain.
    let mut normalized = None;
    let mut gained: Option<Gain> = None;
    if let (Some(t), true) = (p.audio.as_ref().and_then(|a| a.normalize), audio_in.is_some()) {
        let a = audio.take().unwrap();
        let rate = a.sample_rate();
        let start = req.range.start.samples(rate);
        let n = (req.range.end.samples(rate) - start).max(0) as u64;
        progress(&ProgressMeter::new(Stage::Preparing, 0).at(0));
        let (lufs, peak) = loudness::measure(&mut *a, start, n, || cancel.is_cancelled())?;
        let g = loudness::gain_db(lufs, peak, t);
        normalized = Some(Normalized { measured_lufs: lufs, peak_db: peak, gain_db: g, target_lufs: t.lufs });
        gained = Some(Gain { inner: a, gain: 10f32.powf(g as f32 / 20.0) });
    }
    let mut audio: Option<&mut dyn crate::render::AudioRenderer> = match gained.as_mut() {
        Some(g) => Some(g),
        None => audio.map(|a| a as &mut dyn crate::render::AudioRenderer),
    };

    // Two-pass: a first pass over every frame (video only, thrown away) writes the encoder's
    // statistics; the real encode below reads them.
    let two_pass = p.video.as_ref().map(|v| matches!(v.rate_control, RateControl::TwoPass { .. })).unwrap_or(false);
    let stats = stats_path(&req.output);
    let pass2;
    let p = if two_pass {
        let p1 = pass_preset(p, 1, &stats);
        let tmp = pass1_path(&req.output);
        let setup1 = EncoderSetup {
            path: &tmp,
            preset: &p1,
            width: geom.map(|g| g.out_w).unwrap_or(0),
            height: geom.map(|g| g.out_h).unwrap_or(0),
            rate: out_rate,
            src_layout: layout,
            audio_in: None,
            audio_samples: 0,
            seq_audio: (req.source.sample_rate, req.source.channels),
        };
        let enc1 = match Encoder::open(&setup1).with_context(|| format!("opening the first pass {}", tmp.display())) {
            Ok(e) => e,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                remove_stats(&stats);
                return Err(e);
            }
        };
        let color = p.video.as_ref().map(|v| v.color).unwrap_or_default();
        let mut first = |pr: &Progress| progress(&half(pr, 0));
        let r = run_pipeline(enc1, &timing, geom, layout, color, video.as_deref_mut(), None, cancel, &mut first);
        let _ = std::fs::remove_file(&tmp);
        if let Err(e) = r {
            remove_stats(&stats);
            return Err(e.context("first pass"));
        }
        pass2 = pass_preset(p, 2, &stats);
        &pass2
    } else {
        p
    };
    let setup = EncoderSetup {
        path: &req.output,
        preset: p,
        width: geom.map(|g| g.out_w).unwrap_or(0),
        height: geom.map(|g| g.out_h).unwrap_or(0),
        rate: out_rate,
        src_layout: layout,
        audio_in,
        audio_samples: timing.samples,
        seq_audio: (req.source.sample_rate, req.source.channels),
    };
    let encoder = Encoder::open(&setup).with_context(|| format!("opening {}", req.output.display()));
    let encoder = match encoder {
        Ok(e) => e,
        Err(e) => {
            remove_stats(&stats);
            return Err(e);
        }
    };

    let color = p.video.as_ref().map(|v| v.color).unwrap_or_default();
    let mut second = |pr: &Progress| progress(&if two_pass { half(pr, 1) } else { pr.clone() });
    let result = run_pipeline(encoder, &timing, geom, layout, color, video.as_deref_mut(), if audio_in.is_some() { audio.as_deref_mut() } else { None }, cancel, &mut second);
    if two_pass {
        remove_stats(&stats);
    }
    let (info, times) = match result {
        Ok(r) => r,
        Err(e) => {
            let _ = std::fs::remove_file(&req.output);
            return Err(e);
        }
    };
    let mut report = ExportReport {
        output: req.output.to_string_lossy().into_owned(),
        preset: p.id.clone(),
        frames: if has_video { timing.frames } else { 0 },
        samples: if audio_in.is_some() { timing.samples } else { 0 },
        duration_secs: if has_video { timing.duration().secs() } else { req.range.duration().secs() },
        width: setup.width,
        height: setup.height,
        encoders: info,
        times,
        loudness: normalized,
        two_pass,
        ..Default::default()
    };
    if let Some(opts) = &req.verify {
        let t0 = Instant::now();
        let mut meter = ProgressMeter::new(Stage::Verifying, opts.frames as u64);
        meter.tick(0, true, progress);
        let exp = expected_for(req, geom, out_rate, &timing, audio_in.map(|a| a.1));
        let v = verify::verify(&req.output, &exp, video.as_deref_mut(), opts)?;
        report.verify = Some(v);
        report.times.verify = t0.elapsed().as_secs_f64();
    }
    report.elapsed_secs = start.elapsed().as_secs_f64();
    progress(&ProgressMeter::new(Stage::Done, 1).at(1));
    Ok(report)
}

/// Where the two-pass statistics go: next to the output.
pub fn stats_path(output: &Path) -> PathBuf {
    let mut s = output.as_os_str().to_owned();
    s.push(".2pass.log");
    PathBuf::from(s)
}

fn pass1_path(output: &Path) -> PathBuf {
    let ext = output.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    output.with_extension(format!("pass1.{ext}"))
}

/// Delete the statistics files x264 and x265 leave (`.log`, `.log.mbtree`, `.log.cutree`,
/// `.log.temp`).
fn remove_stats(stats: &Path) {
    for suffix in ["", ".mbtree", ".cutree", ".temp", ".mbtree.temp", ".cutree.temp"] {
        let mut s = stats.as_os_str().to_owned();
        s.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(s));
    }
}

/// `p` set up for pass `pass` (1 or 2) of a two-pass encode with statistics in `stats`.
pub fn pass_preset(p: &Preset, pass: u32, stats: &Path) -> Preset {
    let mut q = p.clone();
    if let Some(v) = q.video.as_mut() {
        let path = stats.to_string_lossy().into_owned();
        match v.codec {
            VideoCodec::H265 => {
                // Quoted: av_get_token takes the path literally (Windows paths have ':' and '\\').
                let extra = format!("pass={pass}:stats='{}'", path.replace('\'', ""));
                let params = match v.options.get("x265-params").filter(|e| !e.is_empty()) {
                    Some(e) => format!("{e}:{extra}"),
                    None => extra,
                };
                v.options.insert("x265-params".into(), params);
            }
            _ => {
                v.options.insert("flags".into(), format!("+pass{pass}"));
                v.options.insert("stats".into(), path);
            }
        }
    }
    q
}

/// Progress of one pass of a two-pass encode as progress over both.
fn half(pr: &Progress, pass: u64) -> Progress {
    let mut q = pr.clone();
    q.total = pr.total * 2;
    q.done = pr.done + pass * pr.total;
    if pass == 0 {
        // The second pass takes about as long as the first.
        q.eta_secs = pr.eta_secs.map(|e| e + pr.elapsed_secs + e);
    }
    q
}

/// Sequence sample index (at `rate`) where output frame `k` starts.
fn audio_start(timing: &Timing, k: u64, rate: u32) -> i64 {
    timing.frame_time(k).samples(rate)
}

#[allow(clippy::too_many_arguments)]
fn run_pipeline(
    mut encoder: Encoder,
    timing: &Timing,
    geom: Option<Layout>,
    layout: PixelLayout,
    color: ColorTags,
    mut video: Option<&mut (dyn FrameRenderer + '_)>,
    mut audio: Option<&mut (dyn AudioRenderer + '_)>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(&Progress),
) -> Result<(EncoderInfo, StageTimes)> {
    let started = Instant::now();
    let has_video = encoder.has_video();
    let a_rate = audio.as_deref().map(|a| a.sample_rate()).unwrap_or(48000);
    let a_ch = audio.as_deref().map(|a| a.channels() as usize).unwrap_or(0);
    // Largest audio block: one frame's worth (video) or a tenth of a second (audio only).
    let block = if has_video { (a_rate as f64 / timing.rate.fps()).ceil() as usize + 2 } else { (a_rate / 10) as usize };
    let (to_enc, enc_rx) = mpsc::sync_channel::<Work>(2);
    let (to_render, free_rx) = mpsc::channel::<Work>();
    for _ in 0..3 {
        let frame = geom.filter(|_| has_video).map(|g| FrameSlot::with_color(g, layout, color));
        to_render.send(Work { frame, audio: vec![0.0; block * a_ch.max(1)], audio_len: 0 }).unwrap();
    }
    let worker_cancel = cancel.clone();
    let worker = std::thread::Builder::new().name("razor-export-encode".into()).spawn(move || -> Result<(EncoderInfo, f64)> {
        let mut busy = 0.0;
        while let Ok(w) = enc_rx.recv() {
            let t0 = Instant::now();
            if let Some(f) = &w.frame {
                encoder.push_video(&f.buf, f.enc_offsets(), f.stride)?;
            }
            if w.audio_len > 0 {
                encoder.push_audio(&w.audio[..w.audio_len])?;
            }
            busy += t0.elapsed().as_secs_f64();
            // The render side may have finished and dropped its end; keep draining queued work.
            let _ = to_render.send(w);
        }
        if worker_cancel.is_cancelled() {
            bail!("cancelled");
        }
        let t0 = Instant::now();
        let info = encoder.finish()?;
        Ok((info, busy + t0.elapsed().as_secs_f64()))
    })?;

    let total = if has_video { timing.frames } else { timing.samples };
    let mut meter = ProgressMeter::new(Stage::Rendering, total);
    let mut render_err: Option<anyhow::Error> = None;
    let mut times = StageTimes::default();
    let steps = if has_video { timing.frames } else { 0 };
    // Audio-only: walk the range in blocks.
    let a0 = timing.range.start.samples(a_rate);
    let a_end = timing.range.end.samples(a_rate);
    let mut a_pos = a0;
    let mut k = 0u64;
    loop {
        if cancel.is_cancelled() {
            break;
        }
        if has_video && k >= steps {
            break;
        }
        if !has_video && a_pos >= a_end {
            break;
        }
        let Ok(mut w) = free_rx.recv() else { break };
        if let (Some(f), Some(r)) = (w.frame.as_mut(), video.as_deref_mut()) {
            let t0 = Instant::now();
            let res = r.render(timing.frame_time(k), &mut f.target());
            times.render_video += t0.elapsed().as_secs_f64();
            if let Err(e) = res {
                render_err = Some(e.context(format!("rendering frame {k} at {}", timing.frame_time(k))));
                break;
            }
        }
        w.audio_len = 0;
        if let Some(a) = audio.as_deref_mut() {
            let (s, e) = if has_video {
                (audio_start(timing, k, a_rate), audio_start(timing, k + 1, a_rate))
            } else {
                (a_pos, (a_pos + block as i64).min(a_end))
            };
            let n = (e - s).max(0) as usize;
            let len = n * a_ch;
            if len > w.audio.len() {
                w.audio.resize(len, 0.0);
            }
            let t0 = Instant::now();
            let res = a.render(s, &mut w.audio[..len]);
            times.render_audio += t0.elapsed().as_secs_f64();
            if let Err(err) = res {
                render_err = Some(err.context(format!("mixing audio at sample {s}")));
                break;
            }
            w.audio_len = len;
            a_pos = e;
        } else if !has_video {
            break;
        }
        if to_enc.send(w).is_err() {
            break;
        }
        k += 1;
        meter.tick(if has_video { k } else { (a_pos - a0) as u64 }, false, progress);
    }
    drop(to_enc);
    drop(free_rx);
    let res = worker.join().map_err(|_| anyhow!("the encoder thread panicked"))?;
    if let Some(e) = render_err {
        return Err(e);
    }
    if cancel.is_cancelled() {
        bail!("cancelled");
    }
    let (info, encode) = res?;
    times.encode = encode;
    times.pipeline = started.elapsed().as_secs_f64();
    let mut fin = ProgressMeter::new(Stage::Finishing, total);
    fin.tick(total, true, progress);
    Ok((info, times))
}

/// Default range for a sequence: its in/out marks, else the whole thing.
pub fn default_range(seq: &razor_core::Sequence) -> TimeRange {
    let end = seq.mark_out.unwrap_or_else(|| seq.duration());
    let start = seq.mark_in.unwrap_or(Time::ZERO).min(end);
    TimeRange::new(start, end)
}

/// Output path with the preset's extension.
pub fn with_extension(path: &Path, preset: &Preset) -> PathBuf {
    let ext = preset.container.extension();
    if path.extension().map(|e| e.eq_ignore_ascii_case(ext)).unwrap_or(false) { path.to_path_buf() } else { path.with_extension(ext) }
}

/// True for containers written by `still` instead of a muxer.
pub fn is_image(c: Container) -> bool {
    c.is_image()
}
