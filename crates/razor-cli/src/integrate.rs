//! The only places razor-cli calls into the crates that do the real work. Each spot still
//! waiting on a crate is marked `INTEGRATION(<crate>)` with what to call once it's merged.
//!
//! Linked:
//! - razor-export: `export` loads the `ExportJob`, builds the spec and runs
//!   `razor_export::export_sequence` with
//!   - frames from a [`Frames`] renderer: razor-render's GPU compositor
//!     (`gpu_compositor::GpuFrameRenderer`, NV12 straight off the GPU for 8-bit 4:2:0 presets)
//!     or the CPU compositor (`cpu_compositor::CpuFrameRenderer`), and
//!   - sound from razor-audio's mixer over razor-media's audio decoders
//!     (`audio_mix::MixRenderer`).
//! - `render-frame` draws with the same renderers (the AI `look` tool, thumbnails).
//!
//! Renderer choice (`--renderer`): `auto` (default) opens the GPU and uses razor-render, and
//! falls back to the CPU compositor with a `warn` event when the GPU can't be opened; `gpu`
//! and `cpu` force one. `render-frame --renderer fallback` is the matte-only GPU renderer below,
//! kept (with `bench`) to check the bare GPU path on its own.
//!
//! Still waiting:
//! - razor-analysis: `analyze` still ends with `not_linked`.

use crate::audio_mix::MixRenderer;
use crate::cpu_compositor::{self, CpuFrameRenderer, Unsupported};
use crate::error::{CliError, CliResult};
use crate::fallback::FallbackRenderer;
use crate::frame::FrameTex;
use crate::gpu::{self, AdapterSpec, GpuCtx};
use crate::gpu_compositor::GpuFrameRenderer;
use crate::progress::Progress;
use razor_core::{AnalysisKind, FrameGraph, Project, SequenceId, Time, TimeRange, resolve_frame};
use razor_export::job::{ExportJob, stage_name};
use razor_export::{AudioRenderer, CancelToken};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

/// Draws one resolved frame into a GPU frame texture (the matte-only fallback).
pub trait FrameRenderer {
    fn name(&self) -> &'static str;
    /// Draw `graph` into `target` and submit. The caller waits / reads back.
    fn render(&mut self, gpu: &GpuCtx, graph: &FrameGraph, target: &FrameTex) -> CliResult<()>;
}

impl FrameRenderer for FallbackRenderer {
    fn name(&self) -> &'static str {
        "fallback"
    }
    fn render(&mut self, gpu: &GpuCtx, graph: &FrameGraph, target: &FrameTex) -> CliResult<()> {
        FallbackRenderer::render(self, gpu, graph, target)
    }
}

/// The matte-only GPU renderer `bench` and `render-frame --renderer fallback` use.
pub fn renderer(gpu: &GpuCtx) -> Box<dyn FrameRenderer> {
    Box::new(FallbackRenderer::new(gpu))
}

/// The renderer an export or a still uses.
pub enum Frames {
    Gpu(Box<GpuFrameRenderer>),
    Cpu(Box<CpuFrameRenderer>),
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

impl Frames {
    /// `choice`: auto, gpu or cpu (see the module docs).
    pub fn open<W: Write>(choice: &str, adapter: &AdapterSpec, project: &Project, sequence: SequenceId, progress: &mut Progress<W>) -> CliResult<Frames> {
        match choice {
            "cpu" => Ok(Frames::Cpu(Box::new(CpuFrameRenderer::new(project.clone(), sequence)))),
            "gpu" | "auto" => match gpu::open(adapter) {
                Ok((ctx, _, _)) => {
                    progress.emit(&ctx.event());
                    Ok(Frames::Gpu(Box::new(GpuFrameRenderer::new(ctx, project.clone(), sequence))))
                }
                Err(e) if choice == "auto" => {
                    progress.warn(format!("no GPU ({e}); rendering on the CPU"));
                    Ok(Frames::Cpu(Box::new(CpuFrameRenderer::new(project.clone(), sequence))))
                }
                Err(e) => Err(e),
            },
            other => Err(CliError::Usage(format!("unknown renderer {other} (auto, gpu or cpu)"))),
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Frames::Gpu(_) => "gpu",
            Frames::Cpu(_) => "cpu",
        }
    }

    pub fn as_export(&mut self) -> &mut dyn razor_export::FrameRenderer {
        match self {
            Frames::Gpu(g) => g.as_mut(),
            Frames::Cpu(c) => c.as_mut(),
        }
    }

    /// Everything in `graph` this renderer would refuse (the CPU compositor's list; razor-render
    /// draws everything the timeline can hold).
    pub fn unsupported(&self, graph: &FrameGraph) -> Vec<String> {
        match self {
            Frames::Gpu(_) => Vec::new(),
            Frames::Cpu(_) => cpu_compositor::unsupported(graph),
        }
    }

    /// Straight-alpha RGBA8 of the sequence at `time`, tightly packed.
    pub fn draw_rgba8(&mut self, time: Time, width: u32, height: u32) -> CliResult<Vec<u8>> {
        let res = match self {
            Frames::Gpu(g) => g.draw_rgba8(time, width, height),
            Frames::Cpu(c) => c.draw(time, width, height).map(|canvas| canvas.to_rgba8()),
        };
        res.map_err(|e| match e.downcast_ref::<Unsupported>() {
            Some(u) => CliError::Unsupported(u.0.clone()),
            None => CliError::Export(format!("{e:#}")),
        })
    }

    /// Where the time went, for the `done` detail.
    pub fn stats(&self) -> serde_json::Value {
        match self {
            Frames::Gpu(g) => {
                let s = g.stats;
                json!({"adapter": g.adapter(), "frames": s.frames, "decode_s": r3(s.decode_s), "upload_s": r3(s.upload_s),
                       "composite_s": r3(s.composite_s), "readback_s": r3(s.readback_s), "uploads": s.uploads,
                       "decoders_opened": s.decoders_opened})
            }
            Frames::Cpu(c) => {
                let s = c.stats();
                json!({"frames": s.frames, "decode_s": r3(s.decode_s), "convert_s": r3(s.convert_s), "composite_s": r3(s.composite_s),
                       "decoders_opened": s.decoders_opened})
            }
        }
    }
}

/// Everything `razor-cli export` has checked before handing off.
pub struct ExportRequest<'a> {
    /// The job file: razor-cli's part (`job.job`) plus razor-export's options.
    pub job: &'a ExportJob,
    /// Already remapped to helper paths; every media file it uses exists.
    pub project: &'a Project,
    pub sequence: SequenceId,
    pub range: TimeRange,
    pub frames: u64,
    /// Helper path, parent folder exists.
    pub output: &'a Path,
    /// auto, gpu or cpu.
    pub renderer: &'a str,
}

/// Every frame of `range` the CPU compositor can't draw, as "what (first at 1.234 s)".
pub fn check_range(project: &Project, sequence: SequenceId, range: TimeRange, frames: u64) -> Vec<String> {
    let Some(rate) = project.sequence(sequence).map(|s| s.settings.rate) else { return vec![format!("no sequence {sequence}")] };
    let first = range.start.frame_round(rate);
    let mut seen: BTreeMap<String, Time> = BTreeMap::new();
    for k in 0..frames as i64 {
        let t = Time::from_frames(first + k, rate);
        if let Some(g) = resolve_frame(project, sequence, t) {
            for why in cpu_compositor::unsupported(&g) {
                seen.entry(why).or_insert(t);
            }
        }
    }
    let mut v: Vec<(Time, String)> = seen.into_iter().map(|(w, t)| (t, w)).collect();
    v.sort();
    v.into_iter().map(|(t, w)| format!("{w} (first at {:.3} s)", t.secs())).collect()
}

/// Render and encode the job, reporting `progress` events per razor-export stage ("render",
/// "mux", "verify"). Returns the `done` detail: razor-export's `ExportReport`, plus razor-cli's
/// own `renderer` and per-renderer timing (`gpu` or `cpu`; readers of the report ignore keys
/// they don't know). A file that fails verification ends with a `verify` error (exit 1).
pub fn export<W: Write>(adapter: &AdapterSpec, req: &ExportRequest, progress: &mut Progress<W>) -> CliResult<serde_json::Value> {
    let spec = req.job.spec_with(req.sequence, req.range, req.output).map_err(|e| CliError::Project(format!("{e:#}")))?;
    let mut video = Frames::open(req.renderer, adapter, req.project, req.sequence, progress)?;
    // The CPU compositor refuses what it can't draw before anything is encoded: a half-made
    // export with wrong frames is worse.
    if spec.preset.video.is_some() && matches!(video, Frames::Cpu(_)) {
        let why = check_range(req.project, req.sequence, req.range, req.frames);
        if !why.is_empty() {
            return Err(CliError::Unsupported(why));
        }
    }
    let mut audio = match &spec.preset.audio {
        Some(_) => Some(MixRenderer::new(req.project.clone(), req.sequence).map_err(|e| CliError::Project(format!("{e:#}")))?),
        None => None,
    };
    let cancel = CancelToken::new();
    let has_video = spec.preset.video.is_some();
    let report = {
        let mut cb = |p: &razor_export::Progress| progress.progress(stage_name(p.stage), p.done, p.total);
        razor_export::export_sequence(
            req.project,
            &spec,
            if has_video { Some(video.as_export()) } else { None },
            audio.as_mut().map(|a| a as &mut dyn AudioRenderer),
            &cancel,
            &mut cb,
        )
    }
    .map_err(|e| match e.downcast_ref::<Unsupported>() {
        Some(u) => CliError::Unsupported(u.0.clone()),
        None => CliError::Export(format!("{e:#}")),
    })?;
    if let Some(v) = &report.verify {
        if !v.ok {
            return Err(CliError::Verify(v.problems.clone()));
        }
    }
    let mut detail = serde_json::to_value(&report).map_err(|e| CliError::Internal(e.to_string()))?;
    detail["renderer"] = json!(video.name());
    let mut stats = video.stats();
    stats["audio_decode_s"] = json!(r3(audio.as_ref().map(|a| a.decode_s()).unwrap_or(0.0)));
    detail[video.name()] = stats;
    Ok(detail)
}

pub struct AnalyzeRequest<'a> {
    pub kind: AnalysisKind,
    /// Helper path, exists.
    pub media: &'a Path,
    /// Where the result file goes (format owned by razor-analysis).
    pub out: &'a Path,
}

/// INTEGRATION(razor-analysis): run one analysis job (`razor_analysis` owns the result
/// formats; transcripts use faster-whisper in `~/cb` on the helper) and report progress the
/// same way as export. Return the `detail` JSON for the `done` event.
pub fn analyze<W: Write>(req: &AnalyzeRequest, progress: &mut Progress<W>) -> CliResult<serde_json::Value> {
    let _ = (req, progress);
    Err(CliError::NotLinked { krate: "razor-analysis", what: format!("analyze {:?}", req.kind).to_lowercase() })
}
