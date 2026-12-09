//! The export job between Razor on Windows and `razor-cli export <job.json>` on the render
//! helper (Linux). The wire types live in `razor_core::helper` (`HelperExportJob`,
//! `HelperEvent`, `PathRemap`); this module adds razor-export's options on top and the glue
//! both ends need.
//!
//! # job.json
//!
//! `ExportJob` is `HelperExportJob` flattened, plus razor-export's optional extras, so the file
//! is exactly what razor-cli reads, and razor-cli ignores the extras it doesn't know:
//!
//! ```json
//! {"project": "/home/baron/razor/jobs/Reel-1733/project.razorproj",
//!  "remap": [["C:\\Users\\Baron\\Videos\\a.mov", "/home/baron/razor/media/export/9f3c.../a.mov"]],
//!  "preset": { ...razor_export::Preset... },
//!  "range": [0.0, 30.0],
//!  "output": "/home/baron/razor/jobs/Reel-1733/Reel.mp4",
//!  "sequence": "s3",
//!  "version": 1, "name": "Reel-1733",
//!  "verify": {"frames": 5, "min_psnr": 30.0},
//!  "captions": "not_burned"}
//! ```
//!
//! - `range`: sequence seconds. serde_json can bring an f64 back an ulp off, but it always
//!   rounds back to the exact flicks.
//! - The Windows runner (`helper.rs`) sends a project copy that already uses helper paths and is
//!   pruned to the export range, so `Project::media_used(seq)` of the copy is exactly the set of
//!   files it uploaded; `remap` maps each original Windows path to its cached copy as well.
//!
//! # razor-cli's side (`integrate::export`)
//!
//! ```ignore
//! let job = razor_export::job::ExportJob::load(job_path)?;          // keeps verify/captions
//! let spec = job.spec_with(req.sequence, req.range, req.output)?;   // preset parsed here
//! let report = razor_export::export_sequence(req.project, &spec, Some(&mut frames), Some(&mut mix),
//!     &cancel, &mut |p| progress.progress(razor_export::job::stage_name(p.stage), p.done, p.total))?;
//! // done event: detail = serde_json::to_value(&report); exit 1 if report.verify says not ok.
//! ```
//!
//! The Windows runner starts it as `flock ~/razor-helper.lock ~/razor/bin/razor-cli export
//! job.json` (razor-cli doesn't take the lock itself) and reads `HelperEvent` lines back.

use crate::captions::CaptionExport;
use crate::export::{CancelToken, ExportReport, Progress, Stage};
use crate::preset::Preset;
use crate::render::{AudioRenderer, FrameRenderer};
use crate::sequence::{ExportSpec, export_sequence};
use crate::verify::VerifyOptions;
use anyhow::{Context, Result, anyhow, bail};
pub use razor_core::helper::{HelperEvent, HelperExportJob, PathRemap};
use razor_core::{Project, SequenceId, Time, TimeRange};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const JOB_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExportJob {
    /// What razor-cli reads.
    #[serde(flatten)]
    pub job: HelperExportJob,
    #[serde(default)]
    pub version: u32,
    /// Shown in logs.
    #[serde(default)]
    pub name: String,
    #[serde(default = "verify_on")]
    pub verify: Option<VerifyOptions>,
    #[serde(default)]
    pub captions: CaptionExport,
}

fn verify_on() -> Option<VerifyOptions> {
    Some(VerifyOptions::default())
}

/// One stdout line for an event.
pub fn event_line(e: &HelperEvent) -> String {
    serde_json::to_string(e).expect("event serializes")
}

/// Parse a razor-cli stdout line; None for anything that isn't an event.
pub fn parse_event(line: &str) -> Option<HelperEvent> {
    let l = line.trim();
    if !l.starts_with('{') {
        return None;
    }
    serde_json::from_str(l).ok()
}

pub fn stage_name(s: Stage) -> &'static str {
    match s {
        Stage::Preparing => "preparing",
        Stage::Uploading => "uploading",
        Stage::Waiting => "waiting",
        Stage::Rendering => "render",
        Stage::Copying => "copy",
        Stage::Finishing => "mux",
        Stage::Verifying => "verify",
        Stage::Downloading => "downloading",
        Stage::Done => "done",
    }
}

/// Read a stage name from razor-cli (tolerant: "render", "encode" and "rendering" all work).
pub fn stage_from(name: &str) -> Stage {
    match name.to_ascii_lowercase().as_str() {
        "preparing" | "prepare" | "load" | "loading" => Stage::Preparing,
        "copy" | "copying" => Stage::Copying,
        "finishing" | "finish" | "mux" => Stage::Finishing,
        "verify" | "verifying" | "check" => Stage::Verifying,
        "done" => Stage::Done,
        _ => Stage::Rendering,
    }
}

/// The `progress` event for a razor-export progress report.
pub fn progress_event(p: &Progress) -> HelperEvent {
    HelperEvent::Progress { stage: stage_name(p.stage).into(), done: p.done, total: p.total, fps: p.fps, eta_s: p.eta_secs.unwrap_or(0.0) }
}

/// Back from a `progress` event.
pub fn progress_from(stage: &str, done: u64, total: u64, fps: f64, eta_s: f64) -> Progress {
    Progress { stage: stage_from(stage), done, total, elapsed_secs: 0.0, fps, eta_secs: (eta_s > 0.0 || done < total).then_some(eta_s) }
}

impl ExportJob {
    pub fn new(name: impl Into<String>, project: impl Into<String>, preset: &Preset, output: impl Into<String>) -> ExportJob {
        ExportJob {
            job: HelperExportJob {
                project: project.into(),
                remap: PathRemap::new(),
                preset: serde_json::to_value(preset).expect("preset serializes"),
                range: None,
                output: output.into(),
                sequence: None,
            },
            version: JOB_VERSION,
            name: name.into(),
            verify: verify_on(),
            captions: CaptionExport::default(),
        }
    }

    pub fn load(path: &Path) -> Result<ExportJob> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let job: ExportJob = serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        if job.version > JOB_VERSION {
            bail!("job version {} is newer than this build understands ({JOB_VERSION})", job.version);
        }
        Ok(job)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        std::fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    pub fn preset(&self) -> Result<Preset> {
        let p: Preset = serde_json::from_value(self.job.preset.clone()).context("reading the job's preset")?;
        p.validate()?;
        Ok(p)
    }

    pub fn set_range(&mut self, r: TimeRange) {
        self.job.range = Some([r.start.secs(), r.end.secs()]);
    }
    pub fn time_range(&self) -> Option<TimeRange> {
        self.job.range.map(|[a, b]| TimeRange::new(Time::from_secs(a), Time::from_secs(b)))
    }

    /// A path from the job: remapped, and resolved against `base` when relative.
    pub fn resolve(&self, base: &Path, p: &str) -> PathBuf {
        let m = self.job.remap.apply(p);
        let n = m.replace('\\', "/");
        let abs = n.starts_with('/') || (n.len() > 2 && n.as_bytes()[1] == b':');
        if abs { PathBuf::from(m) } else { base.join(n) }
    }

    /// Load the project and point every path in it (media, LUTs, mattes) at this machine.
    pub fn load_project(&self, base: &Path) -> Result<Project> {
        let path = self.resolve(base, &self.job.project);
        let mut p = Project::load(&path).with_context(|| format!("loading {}", path.display()))?;
        p.remap_paths(&self.job.remap);
        for m in &mut p.media {
            m.path = self.resolve(base, &m.path).to_string_lossy().into_owned();
        }
        Ok(p)
    }

    pub fn sequence_id(&self, project: &Project) -> Result<SequenceId> {
        match &self.job.sequence {
            Some(s) => s.parse::<SequenceId>().map_err(|_| anyhow!("bad sequence id {s:?}")),
            None => project.active_sequence.ok_or_else(|| anyhow!("the project has no sequence to export")),
        }
    }

    /// The export spec for a sequence, range and output razor-cli already worked out.
    pub fn spec_with(&self, sequence: SequenceId, range: TimeRange, output: &Path) -> Result<ExportSpec> {
        Ok(ExportSpec {
            sequence: Some(sequence),
            preset: self.preset()?,
            range: Some(range),
            output: output.to_path_buf(),
            verify: self.verify.clone(),
            captions: self.captions,
        })
    }

    /// The export spec straight from the job.
    pub fn spec(&self, base: &Path, project: &Project) -> Result<ExportSpec> {
        Ok(ExportSpec {
            sequence: Some(self.sequence_id(project)?),
            preset: self.preset()?,
            range: self.time_range(),
            output: self.resolve(base, &self.job.output),
            verify: self.verify.clone(),
            captions: self.captions,
        })
    }
}

/// Run a job with renderers the caller built for it, printing `progress` events to `events`.
pub fn run_job(
    job: &ExportJob,
    base: &Path,
    project: &Project,
    video: Option<&mut (dyn FrameRenderer + '_)>,
    audio: Option<&mut (dyn AudioRenderer + '_)>,
    cancel: &CancelToken,
    events: &mut dyn Write,
) -> Result<ExportReport> {
    let spec = job.spec(base, project)?;
    let mut cb = |p: &Progress| {
        let _ = writeln!(events, "{}", event_line(&progress_event(p)));
        let _ = events.flush();
    };
    export_sequence(project, &spec, video, audio, cancel, &mut cb)
}

/// What a renderer factory returns.
pub type Renderers = (Option<Box<dyn FrameRenderer>>, Option<Box<dyn AudioRenderer>>);

/// A whole `export <job.json>` command for tools that don't have razor-cli's own front end:
/// load, build renderers, export, print events (start, progress, then done or error). Returns
/// the exit code: 0 only when the export finished and passed verification.
pub fn cli_main(job_path: &Path, make: impl FnOnce(&ExportJob, &Project, SequenceId) -> Result<Renderers>) -> i32 {
    let started = std::time::Instant::now();
    let console = std::io::stdout();
    let mut out = console.lock();
    let start = HelperEvent::Start { command: "export".into(), version: env!("CARGO_PKG_VERSION").into(), detail: serde_json::json!({"job": job_path}) };
    let _ = writeln!(out, "{}", event_line(&start));
    let res = (|| -> Result<ExportReport> {
        let job = ExportJob::load(job_path)?;
        let base = job_path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        let project = job.load_project(&base)?;
        let seq = job.sequence_id(&project)?;
        let (mut v, mut a) = make(&job, &project, seq)?;
        let report = run_job(
            &job,
            &base,
            &project,
            v.as_deref_mut().map(|r| r as &mut dyn FrameRenderer),
            a.as_deref_mut().map(|r| r as &mut dyn AudioRenderer),
            &CancelToken::new(),
            &mut out,
        )?;
        if let Some(v) = &report.verify {
            if !v.ok {
                bail!("export written but failed verification: {}", v.problems.join("; "));
            }
        }
        Ok(report)
    })();
    match res {
        Ok(report) => {
            let ev = HelperEvent::Done {
                elapsed_s: started.elapsed().as_secs_f64(),
                output: Some(report.output.clone()),
                detail: serde_json::to_value(&report).unwrap_or_default(),
            };
            let _ = writeln!(out, "{}", event_line(&ev));
            0
        }
        Err(e) => {
            let _ = writeln!(out, "{}", event_line(&HelperEvent::Error { kind: "internal".into(), message: format!("{e:#}") }));
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset;

    #[test]
    fn job_round_trips_and_is_a_helper_job() {
        let p = preset::find(&preset::builtin(), "youtube_1080p").unwrap().clone();
        let mut job = ExportJob::new("test", "/home/baron/razor/jobs/t/project.razorproj", &p, "out.mp4");
        job.job.remap.push(r"C:\Users\Baron\Videos\a.mov", "/home/baron/razor/media/export/k/a.mov");
        job.set_range(TimeRange::new(Time::from_frames(31, razor_core::Rate::FPS_29_97), Time::from_secs(3.0)));
        job.job.sequence = Some("s3".into());
        let s = serde_json::to_string_pretty(&job).unwrap();
        let mut back: ExportJob = serde_json::from_str(&s).unwrap();
        // Seconds on the wire can come back an ulp off, but always round to the exact flicks.
        assert_eq!(back.time_range(), job.time_range());
        assert_eq!(back.time_range().unwrap().start, Time::from_frames(31, razor_core::Rate::FPS_29_97));
        back.job.range = job.job.range;
        assert_eq!(job, back);
        assert_eq!(back.preset().unwrap(), p);
        // razor-cli's own type reads the same file.
        let h: HelperExportJob = serde_json::from_str(&s).unwrap();
        assert_eq!(h.project, job.job.project);
        assert_eq!(h.remap.apply(r"c:\users\baron\videos\a.mov"), "/home/baron/razor/media/export/k/a.mov");
        assert_eq!(h.sequence.as_deref(), Some("s3"));
    }

    #[test]
    fn reads_the_helper_side_minimal_job() {
        // What razor-cli's tests write: no razor-export extras.
        let j = format!(
            r#"{{"project":"C:\\Users\\Baron\\Documents\\Reel.razorproj","remap":[["C:\\Users\\Baron","/home/baron/x"]],"preset":{},"range":null,"output":"C:\\Users\\Baron\\Videos\\NEW\\Reel.mp4","sequence":"3"}}"#,
            serde_json::to_string(&preset::builtin()[0]).unwrap()
        );
        let job: ExportJob = serde_json::from_str(&j).unwrap();
        assert_eq!(job.verify, Some(VerifyOptions::default()));
        let base = Path::new("/tmp/job");
        assert_eq!(job.resolve(base, &job.job.output), PathBuf::from("/home/baron/x/Videos/NEW/Reel.mp4"));
        assert_eq!(job.job.sequence.as_deref().unwrap().parse::<SequenceId>().unwrap(), SequenceId(3));
        assert!(job.preset().is_ok());
    }

    #[test]
    fn events_are_the_helper_events() {
        let p = Progress { stage: Stage::Rendering, done: 120, total: 900, elapsed_secs: 3.8, fps: 31.5, eta_secs: Some(24.8) };
        let line = event_line(&progress_event(&p));
        assert_eq!(line, r#"{"event":"progress","stage":"render","done":120,"total":900,"fps":31.5,"eta_s":24.8}"#);
        let HelperEvent::Progress { stage, done, total, fps, eta_s } = parse_event(&line).unwrap() else { panic!() };
        let back = progress_from(&stage, done, total, fps, eta_s);
        assert_eq!((back.stage, back.done, back.total), (Stage::Rendering, 120, 900));
        assert!(matches!(parse_event(r#"{"event":"done","elapsed_s":28.61,"output":"/x.mp4","detail":{}}"#), Some(HelperEvent::Done { .. })));
        assert_eq!(parse_event("x264 [info]: profile High"), None);
        assert_eq!(
            parse_event(r#"{"event":"error","kind":"missing_media","message":"gone"}"#),
            Some(HelperEvent::Error { kind: "missing_media".into(), message: "gone".into() })
        );
        assert_eq!(stage_from("encode"), Stage::Rendering);
        assert_eq!(stage_from("mux"), Stage::Finishing);
    }
}
