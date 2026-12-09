//! Hooks the panels use for work other crates own: decoded frames (razor-media/engine), scopes
//! (razor-color), meters and loudness (razor-audio), the export queue (razor-export), the
//! Claude runner (razor-ai), transcripts and analysis jobs (razor-analysis), and the font list
//! (razor-render). The shell implements each trait over the real engine and stores it in
//! `AppCtx::panels.hooks`. A hook left at `None` makes its panel say "not connected"; panels
//! never make data up.
//!
//! Every method here is called on the UI thread, usually once per frame, so implementations
//! must answer from a cache and never block (decode, render and I/O happen on their own
//! threads; call `egui::Context::request_repaint` when something new is ready).

use eframe::egui;
use razor_core::*;
use std::path::PathBuf;

/// A picture a panel wants to show (bin thumbnail, multicam angle, scope).
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Picture {
    /// Ready on the GPU. `size` is the picture's size in pixels (panels use it for aspect).
    Ready { texture: egui::TextureId, size: [u32; 2] },
    /// Being made; ask again next frame.
    Pending,
    /// There is no picture (audio-only media, offline file, decode failed).
    Unavailable,
}

/// A registry entry's preview in the Effects browser: a strip of `frames` pictures side by
/// side in one texture (frame `i` is the `i`-th slice from the left).
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Strip {
    Ready { texture: egui::TextureId, frames: u32 },
    Pending,
    Unavailable,
}

/// Preview thumbnails of effects, transitions and generators, rendered by razor-render on a
/// built-in sample picture (`wire/previews.rs`). Asking queues the render; `&self` like
/// `FrameSource`.
pub trait EffectPreviews {
    fn preview(&self, id: &'static str) -> Strip;
}

/// Decoded frames for thumbnails and multicam angles. Takes `&self` because panels ask while
/// drawing from a shared borrow: keep the cache and request queue behind a `Mutex`.
pub trait FrameSource {
    /// Frame of `media` at source time `at`, about `max_width` pixels wide (rotation already
    /// applied, so the size is the upright size).
    fn picture(&self, media: MediaId, at: Time, max_width: u32) -> Picture;
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ScopeKind {
    Waveform,
    Parade,
    Vectorscope,
    Histogram,
}

impl ScopeKind {
    pub const ALL: [ScopeKind; 4] = [ScopeKind::Waveform, ScopeKind::Parade, ScopeKind::Vectorscope, ScopeKind::Histogram];
    pub fn name(self) -> &'static str {
        match self {
            ScopeKind::Waveform => "Waveform",
            ScopeKind::Parade => "RGB Parade",
            ScopeKind::Vectorscope => "Vectorscope",
            ScopeKind::Histogram => "Histogram",
        }
    }
}

/// Video scopes of the program monitor's current frame, drawn by razor-color (graticule
/// included). `&self` for the same reason as `FrameSource`.
pub trait ScopeSource {
    fn scope(&self, kind: ScopeKind, size: [u32; 2]) -> Picture;
}

/// One meter reading in dBFS. Mono sources repeat the value in both channels. Silence is
/// `-f32::INFINITY` or anything below -96.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Meter {
    pub peak_db: [f32; 2],
    /// Peak hold (the highest peak in the last couple of seconds).
    pub hold_db: [f32; 2],
    /// A sample reached 0 dBFS since the last reset.
    pub clipped: bool,
}

/// EBU R128 loudness of the master bus.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Loudness {
    pub momentary: f32,
    pub short_term: f32,
    pub integrated: f32,
    /// Loudness range in LU.
    pub range: f32,
    /// dBTP.
    pub true_peak: f32,
}

/// Live audio levels from the playback mixer.
pub trait MeterSource {
    fn track(&self, track: TrackId) -> Option<Meter>;
    fn master(&self) -> Option<Meter>;
    fn loudness(&self) -> Option<Loudness>;
    /// Start integrated loudness and clip lights over.
    fn reset(&mut self);
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportPreset {
    pub id: String,
    pub name: String,
    /// Shown as a group header in the list ("My Presets", "Social", "Master", "Audio").
    pub group: String,
    /// File extension without the dot ("mp4", "mov", "wav").
    pub container: String,
    /// The whole preset: what the custom settings start from and edit.
    pub preset: razor_export::Preset,
    /// Saved by the user (My Presets): can be renamed and deleted.
    pub user: bool,
}

impl ExportPreset {
    pub fn new(p: &razor_export::Preset) -> ExportPreset {
        ExportPreset {
            id: p.id.clone(),
            name: p.name.clone(),
            group: p.group.clone(),
            container: p.container.extension().to_string(),
            preset: p.clone(),
            user: razor_export::custom::is_user(p),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ExportWhere {
    /// Render on the helper box (the default: keeps this PC free).
    Helper,
    /// Render here ("full power").
    Local,
}

/// What happens to the sequence's caption tracks.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CaptionChoice {
    /// Write an SRT next to the file for every enabled caption track.
    pub sidecar: bool,
    /// Draw captions into the picture: Some(true) burns every track in, Some(false) none,
    /// None keeps each track's own setting.
    pub burn_in: Option<bool>,
}

impl Default for CaptionChoice {
    fn default() -> Self {
        CaptionChoice { sidecar: true, burn_in: None }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportRequest {
    /// The full settings to export with: a stored preset or the custom settings built on one.
    pub preset: razor_export::Preset,
    pub sequence: SequenceId,
    pub range: TimeRange,
    pub output: PathBuf,
    pub location: ExportWhere,
    /// Decode the written file and compare frames against the render.
    pub verify: bool,
    pub captions: CaptionChoice,
    /// One line for the queue ("H.265 1280x720 30 fps CRF 26, AAC 320k, MKV").
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum JobState {
    Queued,
    Running { progress: f32, eta_secs: Option<f32> },
    /// Rendered (and checked, when the job asked for it).
    Done,
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportJob {
    pub id: u64,
    pub name: String,
    pub output: PathBuf,
    pub location: ExportWhere,
    pub state: JobState,
    /// The settings the job runs with, one line.
    pub summary: String,
    /// The written file was checked frame by frame.
    pub verify: bool,
}

/// The export queue owned by razor-export.
pub trait ExportQueue {
    /// Built-in presets and the user's own ("My Presets" group).
    fn presets(&self) -> &[ExportPreset];
    /// Queue a render of a snapshot of `project`. Returns the job id.
    fn add(&mut self, project: &Project, req: ExportRequest) -> Result<u64, String>;
    /// Newest last.
    fn jobs(&self) -> &[ExportJob];
    fn cancel(&mut self, job: u64);
    /// Drop finished, failed and cancelled jobs from the list.
    fn clear_finished(&mut self);
    /// Refresh `jobs()` from the queue. The shell calls it once per frame.
    fn poll(&mut self) {}
    /// Save `preset` under My Presets as `name` (replacing the user preset of that name).
    /// Returns its id.
    fn save_preset(&mut self, preset: &razor_export::Preset, name: &str) -> Result<String, String> {
        let _ = (preset, name);
        Err("Saving presets isn't connected".into())
    }
    fn rename_preset(&mut self, id: &str, name: &str) -> Result<(), String> {
        let _ = (id, name);
        Err("Renaming presets isn't connected".into())
    }
    fn delete_preset(&mut self, id: &str) -> Result<(), String> {
        let _ = id;
        Err("Deleting presets isn't connected".into())
    }
}

/// What the Claude runner reports while it works on a message.
#[derive(Clone, Debug, PartialEq)]
pub enum AiEvent {
    /// A message from the person that the panel didn't send itself (a conversation replayed
    /// when a project reopens its Claude session).
    UserText(String),
    /// More of Claude's reply text.
    TextDelta(String),
    /// Claude called a tool. `summary` is one line ("split V1 at 00:00:04:12"), `detail` the
    /// arguments as pretty JSON.
    ToolCall { id: String, summary: String, detail: String },
    ToolResult { id: String, ok: bool, detail: String },
    /// The turn finished. Its edits are one undo step labeled with `AI_UNDO_PREFIX`.
    Done,
    /// The turn failed or was stopped. Its edits were rolled back.
    Error(String),
}

/// Every AI turn commits its edits as one History step whose label starts with this, so the
/// panel's "Undo AI turn" knows the top of the undo stack is Claude's.
pub const AI_UNDO_PREFIX: &str = "Ask AI";

/// The `claude -p` runner owned by razor-ai.
pub trait AiChat {
    fn send(&mut self, prompt: &str);
    /// Move new events into `out` (the panel reuses the Vec every frame).
    fn poll(&mut self, out: &mut Vec<AiEvent>);
    /// Kill the run; its half-done edits roll back.
    fn stop(&mut self);
    fn running(&self) -> bool;
    /// Model name for the header ("claude-opus-5-5").
    fn model(&self) -> &str;
    /// Claude session id for this project, once there is one.
    fn session(&self) -> Option<&str>;
    /// Forget the conversation and start a fresh session.
    fn new_session(&mut self);
}

/// Transcript of one media file, from razor-analysis.
pub enum TranscriptState<'a> {
    /// Words in source time, in order.
    Ready(&'a [Word]),
    /// Being transcribed on the helper.
    Pending,
    Failed(&'a str),
    /// Never analyzed (or the media has no audio).
    Missing,
}

pub trait TranscriptSource {
    fn words(&mut self, media: MediaId) -> TranscriptState<'_>;
    /// Bumps whenever any transcript finishes loading, so panels know to rebuild caches.
    fn generation(&self) -> u64;
}

/// Background analysis and proxies (run on the helper by razor-analysis).
pub trait AnalysisJobs {
    fn request(&mut self, media: MediaId, kind: AnalysisKind);
    fn make_proxy(&mut self, media: MediaId);
    /// How far a queued or running job is, 0..1: `kind` None asks about the proxy. None when
    /// nothing for it is in the queue or the queue can't say.
    fn progress(&self, _media: MediaId, _kind: Option<AnalysisKind>) -> Option<f32> {
        None
    }
}

/// Installed font families, from the text renderer's font database.
pub trait FontList {
    fn families(&self) -> &[String];
}

/// Every hook the panels use. The shell fills these in at startup.
/// What Auto Color or Match Color should grade.
#[derive(Clone, Debug, PartialEq)]
pub enum GradeKind {
    /// Auto Color on `items` (the playhead frame counts for a clip under it).
    Auto { items: Vec<ItemId>, playhead: Time },
    /// Match `items` to `reference`. `all`: "Match all clips to this one" (for the message).
    Match { items: Vec<ItemId>, reference: razor_color::auto::Reference, all: bool },
}

/// A grade to measure, on a copy of the project.
#[derive(Clone, Debug)]
pub struct GradeJob {
    pub project: std::sync::Arc<Project>,
    pub seq: SequenceId,
    pub kind: GradeKind,
}

/// A finished measurement: the plans to write (one undo step) and the clips that couldn't be
/// graded, with why.
#[derive(Clone, Debug)]
pub struct GradeDone {
    pub seq: SequenceId,
    pub label: String,
    pub is_match: bool,
    pub plans: Vec<razor_color::auto::Plan>,
    pub failed: Vec<(ItemId, String)>,
}

/// Auto Color and Match Color measure decoded frames, so they run on a worker with the GPU
/// (`wire/grade.rs`). `start` returns at once (false while a job runs); `poll` hands back a
/// finished job once; `progress` says what it's doing.
pub trait Grader {
    fn start(&self, job: GradeJob) -> bool;
    fn poll(&self) -> Option<GradeDone>;
    fn progress(&self) -> Option<String>;
}

#[derive(Default)]
pub struct Hooks {
    pub frames: Option<Box<dyn FrameSource>>,
    pub scopes: Option<Box<dyn ScopeSource>>,
    pub meters: Option<Box<dyn MeterSource>>,
    pub export: Option<Box<dyn ExportQueue>>,
    pub ai: Option<Box<dyn AiChat>>,
    pub transcripts: Option<Box<dyn TranscriptSource>>,
    pub analysis: Option<Box<dyn AnalysisJobs>>,
    pub fonts: Option<Box<dyn FontList>>,
    pub previews: Option<Box<dyn EffectPreviews>>,
    pub grader: Option<Box<dyn Grader>>,
}
