//! The only places razor-cli calls into the crates that do the real work. Each spot still
//! waiting on a crate is marked `INTEGRATION(<crate>)` with what to call once it's merged.
//!
//! Linked today:
//! - razor-export: `export` loads the `ExportJob`, builds the spec and runs
//!   `razor_export::export_sequence` with
//!   - frames from the CPU compositor (`cpu_compositor::CpuFrameRenderer`: razor-media
//!     decodes, the compositor draws transforms, opacity and dissolves on the CPU), and
//!   - sound from razor-audio's mixer over razor-media's audio decoders
//!     (`audio_mix::MixRenderer`).
//! - `render-frame` draws with the same CPU compositor by default (no GPU needed), so the AI
//!   `look` tool and thumbnails can run on the helper too.
//!
//! Still waiting:
//! - razor-render: the GPU compositor. When it lands, `export_frames` and `still_frames`
//!   return it behind `razor_export::FrameRenderer` (it should write `Nv12` for 8-bit 4:2:0
//!   presets: the GPU converts and reads back 1.5 bytes a pixel, which is the fast path),
//!   `export` opens the GPU first (`gpu::open(adapter)`, as `bench` does), and the CPU
//!   compositor stays reachable as `render-frame --renderer cpu` for checking one against the
//!   other. The GPU-side `FrameRenderer` below (the matte-only fallback) is what `bench` and
//!   `render-frame --renderer fallback` use to check the bare GPU path.
//! - razor-analysis: `analyze` still ends with `not_linked`.

use crate::audio_mix::MixRenderer;
use crate::cpu_compositor::{self, CpuFrameRenderer, Unsupported};
use crate::error::{CliError, CliResult};
use crate::fallback::FallbackRenderer;
use crate::frame::FrameTex;
use crate::gpu::{AdapterSpec, GpuCtx};
use crate::progress::Progress;
use razor_core::{AnalysisKind, FrameGraph, Project, SequenceId, Time, TimeRange, resolve_frame};
use razor_export::job::{ExportJob, stage_name};
use razor_export::{AudioRenderer, CancelToken};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

/// Draws one resolved frame into a GPU frame texture (the matte-only fallback today).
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

/// The GPU renderer `bench` and `render-frame --renderer fallback` use.
pub fn renderer(gpu: &GpuCtx) -> Box<dyn FrameRenderer> {
    Box::new(FallbackRenderer::new(gpu))
}

/// The frame renderer exports use.
/// INTEGRATION(razor-render): return razor-render's compositor here (it takes a GPU).
pub fn export_frames(project: &Project, sequence: SequenceId) -> CpuFrameRenderer {
    CpuFrameRenderer::new(project.clone(), sequence)
}

/// The renderer `render-frame` uses by default (stills for `look` and thumbnails).
/// INTEGRATION(razor-render): same as `export_frames`.
pub fn still_frames(project: &Project, sequence: SequenceId) -> CpuFrameRenderer {
    CpuFrameRenderer::new(project.clone(), sequence)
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
}

/// Every frame of `range` the export renderer can't draw, as "what (first at 1.234 s)".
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

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// Render and encode the job, reporting `progress` events per razor-export stage ("render",
/// "mux", "verify"). Returns the `done` detail: razor-export's `ExportReport`, plus razor-cli's
/// own `renderer` and `cpu` timing keys (readers of the report ignore keys they don't know).
/// A file that fails verification ends with a `verify` error (exit 1).
pub fn export<W: Write>(adapter: &AdapterSpec, req: &ExportRequest, progress: &mut Progress<W>) -> CliResult<serde_json::Value> {
    // The CPU compositor doesn't need the GPU.
    let _ = adapter;
    let spec = req.job.spec_with(req.sequence, req.range, req.output).map_err(|e| CliError::Project(format!("{e:#}")))?;
    // Refuse before encoding anything: a half-made export with wrong frames is worse.
    if spec.preset.video.is_some() {
        let why = check_range(req.project, req.sequence, req.range, req.frames);
        if !why.is_empty() {
            return Err(CliError::Unsupported(why));
        }
    }
    let mut video = export_frames(req.project, req.sequence);
    let mut audio = match &spec.preset.audio {
        Some(_) => Some(MixRenderer::new(req.project.clone(), req.sequence).map_err(|e| CliError::Project(format!("{e:#}")))?),
        None => None,
    };
    let cancel = CancelToken::new();
    let mut cb = |p: &razor_export::Progress| progress.progress(stage_name(p.stage), p.done, p.total);
    let report = razor_export::export_sequence(
        req.project,
        &spec,
        if spec.preset.video.is_some() { Some(&mut video as &mut dyn razor_export::FrameRenderer) } else { None },
        audio.as_mut().map(|a| a as &mut dyn AudioRenderer),
        &cancel,
        &mut cb,
    )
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
    let stats = video.stats();
    detail["renderer"] = json!("cpu");
    detail["cpu"] = json!({
        "frames": stats.frames,
        "decode_s": r3(stats.decode_s),
        "convert_s": r3(stats.convert_s),
        "composite_s": r3(stats.composite_s),
        "decoders_opened": stats.decoders_opened,
        "audio_decode_s": r3(audio.as_ref().map(|a| a.decode_s()).unwrap_or(0.0)),
    });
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
