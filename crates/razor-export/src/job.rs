//! The export job contract between Razor on Windows and `razor-cli export <job.json>` on the
//! render helper (Linux).
//!
//! # Wire format
//!
//! The JSON is a superset of `razor_core::helper::HelperExportJob` (the helper-linux side's
//! type), so razor-cli can read it with either struct:
//!
//! ```json
//! {"project": "/home/baron/razor/jobs/Reel-1733/project.razor",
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
//! - `project`, `output`: absolute helper paths (relative ones resolve against the job folder).
//! - `remap`: `[from, to]` prefix rules, longest match wins, case-insensitive, `\` = `/`, whole
//!   path components only. The Windows runner writes one rule per shipped file (original path
//!   to its cached copy). The project copy it sends already has helper paths too, and has items
//!   outside the range, disabled items and hidden-track items removed, so every media file the
//!   sequence references exists on the helper.
//! - `range`: `[start, end]` sequence seconds (f64 round-trips flicks exactly for any length of
//!   project). Null: the sequence's in/out marks, else all of it.
//! - `sequence`: `"s3"` (or `"3"`). Null: the active sequence.
//! - `version`, `name`, `verify`, `captions`: razor-export's extras; razor-cli passes the job to
//!   razor-export, which reads them.
//!
//! # razor-cli's side
//!
//! 1. Load the job, the project, apply `remap` (`ExportJob::load` + `load_project` do both).
//! 2. Build a `FrameRenderer` (compositor on the HD 8570 over Vulkan) and an `AudioRenderer`
//!    (mixer) for the sequence.
//! 3. Call `run_job` (or `sequence::export_sequence` with `job.spec()`), turning each
//!    `Progress` into a `progress` event with `progress_event`.
//! 4. Print one JSON object per line on stdout (`WireEvent`, the same shape as
//!    `razor_core::helper::HelperEvent`). The last line is `done` (its `detail` is the
//!    `ExportReport` as JSON) or `error`. Exit 0 only after `done`.
//!
//! The Windows runner starts it as `flock ~/razor-helper.lock <cli> export job.json` inside the
//! job folder, so every helper job queues instead of running the 4 GB box out of RAM.

use crate::captions::CaptionExport;
use crate::export::{CancelToken, ExportReport, Progress, Stage};
use crate::preset::Preset;
use crate::render::{AudioRenderer, FrameRenderer};
use crate::sequence::{ExportSpec, export_sequence};
use crate::verify::VerifyOptions;
use anyhow::{Context, Result, anyhow, bail};
use razor_core::{Project, SequenceId, Time, TimeRange};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const JOB_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExportJob {
    pub project: String,
    #[serde(default)]
    pub remap: Vec<(String, String)>,
    pub preset: Preset,
    #[serde(default)]
    pub range: Option<[f64; 2]>,
    pub output: String,
    #[serde(default)]
    pub sequence: Option<String>,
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

/// One line of razor-cli's stdout, tagged by `"event"`. Same shape as
/// `razor_core::helper::HelperEvent`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WireEvent {
    Start {
        command: String,
        version: String,
        #[serde(default)]
        detail: serde_json::Value,
    },
    Gpu {
        name: String,
        backend: String,
        device_type: String,
        driver: String,
        driver_info: String,
    },
    Info {
        data: serde_json::Value,
    },
    Progress {
        stage: String,
        done: u64,
        total: u64,
        fps: f64,
        eta_s: f64,
    },
    Warn {
        message: String,
    },
    Done {
        elapsed_s: f64,
        #[serde(default)]
        output: Option<String>,
        #[serde(default)]
        detail: serde_json::Value,
    },
    Error {
        kind: String,
        message: String,
    },
}

impl WireEvent {
    pub fn to_line(&self) -> String {
        serde_json::to_string(self).expect("event serializes")
    }
    /// Parse a stdout line; None for anything that isn't an event.
    pub fn parse(line: &str) -> Option<WireEvent> {
        let l = line.trim();
        if !l.starts_with('{') {
            return None;
        }
        serde_json::from_str(l).ok()
    }
}

pub fn stage_name(s: Stage) -> &'static str {
    match s {
        Stage::Preparing => "preparing",
        Stage::Uploading => "uploading",
        Stage::Waiting => "waiting",
        Stage::Rendering => "render",
        Stage::Copying => "copy",
        Stage::Finishing => "finishing",
        Stage::Verifying => "verify",
        Stage::Downloading => "downloading",
        Stage::Done => "done",
    }
}

/// Read a stage name from razor-cli (tolerant: "render" and "rendering" both work).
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
pub fn progress_event(p: &Progress) -> WireEvent {
    WireEvent::Progress { stage: stage_name(p.stage).into(), done: p.done, total: p.total, fps: p.fps, eta_s: p.eta_secs.unwrap_or(0.0) }
}

/// Back from a `progress` event.
pub fn progress_from(stage: &str, done: u64, total: u64, fps: f64, eta_s: f64) -> Progress {
    Progress { stage: stage_from(stage), done, total, elapsed_secs: 0.0, fps, eta_secs: (eta_s > 0.0 || done < total).then_some(eta_s) }
}

/// Longest-prefix remap with the same rules as `razor_core::helper::PathRemap`.
pub fn remap_path(rules: &[(String, String)], path: &str) -> Option<String> {
    fn norm(p: &str) -> String {
        let mut s = p.replace('\\', "/");
        while s.len() > 1 && s.ends_with('/') && !s.ends_with(":/") {
            s.pop();
        }
        s
    }
    let p = norm(path);
    let pl = p.to_lowercase();
    let mut best: Option<(usize, &str)> = None;
    for (from, to) in rules {
        let f = norm(from).to_lowercase();
        if f.is_empty() || !pl.starts_with(&f) {
            continue;
        }
        let rest = &pl[f.len()..];
        if !(rest.is_empty() || rest.starts_with('/') || f.ends_with('/')) {
            continue;
        }
        if best.map(|(n, _)| f.len() > n).unwrap_or(true) {
            best = Some((f.len(), to.as_str()));
        }
    }
    let (n, to) = best?;
    let cut = pl[..n].chars().count();
    let rest: String = p.chars().skip(cut).collect();
    let to = norm(to);
    let rest = rest.trim_start_matches('/');
    Some(if rest.is_empty() {
        to
    } else if to.ends_with('/') {
        format!("{to}{rest}")
    } else {
        format!("{to}/{rest}")
    })
}

impl ExportJob {
    pub fn new(name: impl Into<String>, project: impl Into<String>, preset: Preset, output: impl Into<String>) -> ExportJob {
        ExportJob {
            project: project.into(),
            remap: Vec::new(),
            preset,
            range: None,
            output: output.into(),
            sequence: None,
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

    pub fn set_range(&mut self, r: TimeRange) {
        self.range = Some([r.start.secs(), r.end.secs()]);
    }
    pub fn time_range(&self) -> Option<TimeRange> {
        self.range.map(|[a, b]| TimeRange::new(Time::from_secs(a), Time::from_secs(b)))
    }

    /// A path from the job: remapped, and resolved against `base` when relative.
    pub fn resolve(&self, base: &Path, p: &str) -> PathBuf {
        let m = remap_path(&self.remap, p).unwrap_or_else(|| p.to_string());
        let n = m.replace('\\', "/");
        let abs = n.starts_with('/') || (n.len() > 2 && n.as_bytes()[1] == b':');
        if abs { PathBuf::from(m) } else { base.join(n) }
    }

    /// Load the project and point every media and effect file at this machine's copies.
    pub fn load_project(&self, base: &Path) -> Result<Project> {
        let path = self.resolve(base, &self.project);
        let mut p = Project::load(&path).with_context(|| format!("loading {}", path.display()))?;
        for m in &mut p.media {
            m.path = self.resolve(base, &m.path).to_string_lossy().into_owned();
        }
        Ok(p)
    }

    pub fn sequence_id(&self, project: &Project) -> Result<SequenceId> {
        match &self.sequence {
            Some(s) => s.parse::<SequenceId>().map_err(|_| anyhow!("bad sequence id {s:?}")),
            None => project.active_sequence.ok_or_else(|| anyhow!("the project has no sequence to export")),
        }
    }

    pub fn spec(&self, base: &Path, project: &Project) -> Result<ExportSpec> {
        Ok(ExportSpec {
            sequence: Some(self.sequence_id(project)?),
            preset: self.preset.clone(),
            range: self.time_range(),
            output: self.resolve(base, &self.output),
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
        let _ = writeln!(events, "{}", progress_event(p).to_line());
        let _ = events.flush();
    };
    export_sequence(project, &spec, video, audio, cancel, &mut cb)
}

/// What a renderer factory returns.
pub type Renderers = (Option<Box<dyn FrameRenderer>>, Option<Box<dyn AudioRenderer>>);

/// A whole `export <job.json>` command: load, build renderers, export, print events (start,
/// progress, then done or error). Returns the exit code: 0 only when the export finished and
/// passed verification.
pub fn cli_main(job_path: &Path, make: impl FnOnce(&ExportJob, &Project, SequenceId) -> Result<Renderers>) -> i32 {
    let started = std::time::Instant::now();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let _ = writeln!(out, "{}", WireEvent::Start { command: "export".into(), version: env!("CARGO_PKG_VERSION").into(), detail: serde_json::json!({"job": job_path}) }.to_line());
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
            let ev = WireEvent::Done {
                elapsed_s: started.elapsed().as_secs_f64(),
                output: Some(report.output.clone()),
                detail: serde_json::to_value(&report).unwrap_or_default(),
            };
            let _ = writeln!(out, "{}", ev.to_line());
            0
        }
        Err(e) => {
            let _ = writeln!(out, "{}", WireEvent::Error { kind: "export".into(), message: format!("{e:#}") }.to_line());
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset;

    #[test]
    fn job_round_trips() {
        let mut job = ExportJob::new("test", "/home/baron/razor/jobs/t/project.razor", preset::find(&preset::builtin(), "youtube_1080p").unwrap().clone(), "out.mp4");
        job.remap.push((r"C:\Users\Baron\Videos\a.mov".into(), "/home/baron/razor/media/k/a.mov".into()));
        job.set_range(TimeRange::new(Time::from_frames(31, razor_core::Rate::FPS_29_97), Time::from_secs(3.0)));
        job.sequence = Some("s3".into());
        let s = serde_json::to_string_pretty(&job).unwrap();
        let mut back: ExportJob = serde_json::from_str(&s).unwrap();
        // Seconds on the wire can come back an ulp off, but always round to the exact flicks.
        assert_eq!(back.time_range(), job.time_range());
        assert_eq!(back.time_range().unwrap().start, Time::from_frames(31, razor_core::Rate::FPS_29_97));
        back.range = job.range;
        assert_eq!(job, back);
    }

    #[test]
    fn reads_the_helper_side_minimal_job() {
        // What razor_core::helper::HelperExportJob writes: no razor-export extras.
        let j = format!(
            r#"{{"project":"C:\\Users\\Baron\\Documents\\Reel.razor","remap":[["C:\\Users\\Baron","/home/baron/x"]],"preset":{},"range":null,"output":"C:\\Users\\Baron\\Videos\\NEW\\Reel.mp4","sequence":"3"}}"#,
            serde_json::to_string(&preset::builtin()[0]).unwrap()
        );
        let job: ExportJob = serde_json::from_str(&j).unwrap();
        assert_eq!(job.verify, Some(VerifyOptions::default()));
        let base = Path::new("/tmp/job");
        assert_eq!(job.resolve(base, &job.output), PathBuf::from("/home/baron/x/Videos/NEW/Reel.mp4"));
        assert_eq!(job.sequence.as_deref().unwrap().parse::<SequenceId>().unwrap(), SequenceId(3));
    }

    #[test]
    fn remap_rules_match_the_helper_side() {
        let r = vec![
            (r"C:\Users\Baron\Videos".to_string(), "/home/baron/razor/media/v".to_string()),
            (r"C:\Users\Baron\Videos\NEW".to_string(), "/home/baron/razor/media/new/".to_string()),
        ];
        assert_eq!(remap_path(&r, r"c:\users\baron\videos\NEW\Clip 1.mp4").as_deref(), Some("/home/baron/razor/media/new/Clip 1.mp4"));
        assert_eq!(remap_path(&r, r"C:\Users\Baron\Videos2\a.mov"), None);
        assert_eq!(remap_path(&r, r"C:\Users\Baron\Videos\a.mov").as_deref(), Some("/home/baron/razor/media/v/a.mov"));
        // A whole-file rule.
        let f = vec![(r"C:\x\a b.mov".to_string(), "/m/k/a b.mov".to_string())];
        assert_eq!(remap_path(&f, r"C:\x\a b.mov").as_deref(), Some("/m/k/a b.mov"));
    }

    #[test]
    fn events_match_the_helper_side_format() {
        let p = Progress { stage: Stage::Rendering, done: 120, total: 900, elapsed_secs: 3.8, fps: 31.5, eta_secs: Some(24.8) };
        let line = progress_event(&p).to_line();
        assert_eq!(line, r#"{"event":"progress","stage":"render","done":120,"total":900,"fps":31.5,"eta_s":24.8}"#);
        let WireEvent::Progress { stage, done, total, fps, eta_s } = WireEvent::parse(&line).unwrap() else { panic!() };
        let back = progress_from(&stage, done, total, fps, eta_s);
        assert_eq!((back.stage, back.done, back.total), (Stage::Rendering, 120, 900));
        let done = WireEvent::parse(r#"{"event":"done","elapsed_s":28.61,"output":"/x.mp4","detail":{}}"#).unwrap();
        assert!(matches!(done, WireEvent::Done { .. }));
        assert_eq!(WireEvent::parse("x264 [info]: profile High"), None);
        let e = WireEvent::parse(r#"{"event":"error","kind":"missing_media","message":"gone"}"#).unwrap();
        assert_eq!(e, WireEvent::Error { kind: "missing_media".into(), message: "gone".into() });
    }
}
