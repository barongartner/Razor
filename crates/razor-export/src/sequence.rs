//! Exporting a sequence of a project: picks the range (in/out marks or the whole sequence),
//! reads the sequence format, tries smart rendering when the preset asks for it, and writes SRT
//! sidecars for caption tracks.

use crate::captions::{self, CaptionExport};
use crate::export::{self, CancelToken, ExportReport, ExportRequest, Progress};
use crate::preset::Preset;
use crate::render::{AudioRenderer, FrameRenderer};
use crate::smart;
use crate::timing::SourceFormat;
use crate::verify::VerifyOptions;
use anyhow::{Result, anyhow};
use razor_core::{Project, SequenceId, TimeRange};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExportSpec {
    /// None: the project's active sequence.
    #[serde(default)]
    pub sequence: Option<SequenceId>,
    pub preset: Preset,
    /// None: the sequence's in/out marks, else all of it.
    #[serde(default)]
    pub range: Option<TimeRange>,
    pub output: PathBuf,
    #[serde(default = "verify_on")]
    pub verify: Option<VerifyOptions>,
    #[serde(default)]
    pub captions: CaptionExport,
}

fn verify_on() -> Option<VerifyOptions> {
    Some(VerifyOptions::default())
}

impl ExportSpec {
    pub fn new(preset: Preset, output: impl Into<PathBuf>) -> ExportSpec {
        ExportSpec { sequence: None, preset, range: None, output: output.into(), verify: verify_on(), captions: CaptionExport::default() }
    }
}

/// The sequence and the fully resolved request for `spec`.
pub fn resolve(project: &Project, spec: &ExportSpec) -> Result<(SequenceId, ExportRequest)> {
    let id = spec.sequence.or(project.active_sequence).ok_or_else(|| anyhow!("no sequence to export"))?;
    let seq = project.sequence(id).ok_or_else(|| anyhow!("sequence {id} isn't in the project"))?;
    let range = spec.range.unwrap_or_else(|| export::default_range(seq));
    Ok((
        id,
        ExportRequest {
            preset: spec.preset.clone(),
            output: export::with_extension(&spec.output, &spec.preset),
            range,
            source: SourceFormat::from(&seq.settings),
            verify: spec.verify.clone(),
        },
    ))
}

/// Export a sequence locally with the given renderers.
pub fn export_sequence(
    project: &Project,
    spec: &ExportSpec,
    video: Option<&mut (dyn FrameRenderer + '_)>,
    audio: Option<&mut (dyn AudioRenderer + '_)>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(&Progress),
) -> Result<ExportReport> {
    let (id, req) = resolve(project, spec)?;
    let mut report = if spec.preset.smart_render && smart::applies(&spec.preset) {
        smart::export_smart(project, id, &req, video, audio, cancel, progress)?
    } else {
        export::export(&req, video, audio, cancel, progress)?
    };
    let seq = project.sequence(id).unwrap();
    let srts = captions::write_sidecars(seq, req.range, &req.output, spec.captions)?;
    report.files.extend(srts.into_iter().map(|p| p.to_string_lossy().into_owned()));
    Ok(report)
}

/// Presets offered by the export dialog, with the one to preselect.
pub fn default_preset(list: &[Preset]) -> Option<&Preset> {
    list.iter().find(|p| p.id == "youtube_1080p").or_else(|| list.first())
}
