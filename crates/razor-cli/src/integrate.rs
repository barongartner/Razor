//! The only places razor-cli calls into crates that were written in parallel with it:
//! razor-gpu, razor-render, razor-export and razor-analysis. Each spot is marked
//! `INTEGRATION(<crate>)` with what to call once that crate is merged. Until then:
//! - rendering uses the built-in `FallbackRenderer` (background + Color Mattes),
//! - `export` and `analyze` validate everything, open the GPU, then stop with a
//!   `not_linked` error (exit code 3) instead of pretending to work.
//!
//! Wiring it up after the merge:
//! 1. Add razor-gpu, razor-render, razor-export, razor-analysis to Cargo.toml.
//! 2. `GpuCtx` to `razor_gpu::Gpu`: `razor_gpu::Gpu { device: ctx.device.clone(),
//!    queue: ctx.queue.clone(), adapter_info: ctx.info.clone() }` (same fields).
//!    `FrameTex` maps onto `razor_gpu::Frame` the same way.
//! 3. Fill in the three functions below. Nothing else in razor-cli changes.

use crate::error::{CliError, CliResult};
use crate::fallback::FallbackRenderer;
use crate::frame::FrameTex;
use crate::gpu::GpuCtx;
use crate::progress::Progress;
use razor_core::helper::HelperExportJob;
use razor_core::{AnalysisKind, FrameGraph, Project, SequenceId, TimeRange};
use std::io::Write;
use std::path::Path;

/// Draws one resolved frame into a frame texture.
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

/// INTEGRATION(razor-render): return razor-render's compositor behind `FrameRenderer`
/// (convert `GpuCtx`/`FrameTex` as in the module docs). Worth keeping the fallback reachable
/// (an option on render-frame) so the bare GPU path can still be checked on its own.
pub fn renderer(gpu: &GpuCtx) -> Box<dyn FrameRenderer> {
    Box::new(FallbackRenderer::new(gpu))
}

/// Everything `razor-cli export` has checked before handing off.
pub struct ExportRequest<'a> {
    pub job: &'a HelperExportJob,
    /// Already remapped to helper paths; every media file it uses exists.
    pub project: &'a Project,
    pub sequence: SequenceId,
    pub range: TimeRange,
    pub frames: u64,
    /// Helper path, parent folder exists.
    pub output: &'a Path,
}

/// INTEGRATION(razor-export): build razor-export's `ExportJob` from `req` (its preset comes
/// from `req.job.preset`, which razor-cli passes through untouched), run it on `gpu`, and
/// report through `progress.progress("render" | "encode" | "mux", done, total)`. Return the
/// `detail` JSON for the final `done` event (codec, size, bytes, frame checks).
pub fn export<W: Write>(gpu: &GpuCtx, req: &ExportRequest, progress: &mut Progress<W>) -> CliResult<serde_json::Value> {
    let _ = (gpu, req, progress);
    Err(CliError::NotLinked { krate: "razor-export", what: "export".into() })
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
