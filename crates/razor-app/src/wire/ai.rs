//! Ask AI on razor-ai: the `ToolServer` gets an `EditorHost` over the live project, the panel's
//! `AiChat` hook drives the `claude -p` `Runner`. Tool calls arrive on the tool server's worker
//! threads; edits are handed to the UI thread (the only place the project is mutated) and run
//! inside the History transaction that the message opened, so one message is one undo step.

use crate::panels::hooks::{AI_UNDO_PREFIX, AiChat, AiEvent};
use crate::wire::hooks::Snapshot;
use crate::wire::render::Offline;
use eframe::egui;
use parking_lot::Mutex;
use razor_ai::{Applied, EditFn, EditorHost, RenderedFrame, Runner, RunnerConfig, ToolServer};
use razor_core::{Project, SequenceId, Time};
use razor_gpu::Gpu;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

/// Work for the UI thread, in order.
pub enum UiOp {
    Begin(String),
    Edit { label: String, edit: EditFn, reply: Sender<Result<Applied, String>> },
    Commit,
    Abort,
    /// The `export` tool: queue an export (the queue lives on the UI thread).
    Export { call: razor_ai::ExportCall, reply: Sender<Result<serde_json::Value, String>> },
    /// The `export_status` tool.
    ExportJobs { reply: Sender<Result<serde_json::Value, String>> },
}

pub struct AiShared {
    pub ops: Mutex<Vec<UiOp>>,
    /// Playhead and selection, sent in front of each message.
    pub editor_state: Mutex<String>,
    pub snapshot: Snapshot,
    ctx: egui::Context,
    gpu: Gpu,
    offline: Mutex<Option<Offline>>,
}

impl AiShared {
    pub fn new(snapshot: Snapshot, ctx: egui::Context, gpu: Gpu) -> Arc<AiShared> {
        Arc::new(AiShared { ops: Mutex::new(Vec::new()), editor_state: Mutex::new(String::new()), snapshot, ctx, gpu, offline: Mutex::new(None) })
    }
    pub fn push(&self, op: UiOp) {
        self.ops.lock().push(op);
        self.ctx.request_repaint();
    }
}

struct Host(Arc<AiShared>);

impl EditorHost for Host {
    fn project(&self) -> Arc<Project> {
        self.0.snapshot.lock().clone()
    }

    fn apply(&self, label: &str, edit: EditFn) -> Result<Applied, String> {
        let (tx, rx) = channel();
        self.0.push(UiOp::Edit { label: label.to_string(), edit, reply: tx });
        rx.recv_timeout(Duration::from_secs(60)).map_err(|_| "the editor didn't apply the edit in time".to_string())?
    }

    fn render_frames(&self, seq: SequenceId, times: &[Time], width: u32) -> Result<Vec<RenderedFrame>, String> {
        let p = self.0.snapshot.lock().clone();
        let mut g = self.0.offline.lock();
        let off = g.get_or_insert_with(|| Offline::new(&self.0.gpu, p.clone(), seq));
        off.set_project(p, seq);
        let (w, h) = off.size_for_width(width);
        let mut out = Vec::new();
        for t in times {
            let px = off.rgba(*t, w, h).map_err(|e| e.to_string())?;
            let rgb: Vec<u8> = px.chunks_exact(4).flat_map(|c| [c[0], c[1], c[2]]).collect();
            let mut data = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut data, 85).encode(&rgb, w, h, image::ExtendedColorType::Rgb8).map_err(|e| e.to_string())?;
            out.push(RenderedFrame { time: *t, mime: "image/jpeg".into(), data });
        }
        Ok(out)
    }

    /// normalize_loudness measures the mix with the same decoder export uses (audio only, light
    /// on the CPU). Voiceover, search, masks, reframe detection and AI audio renders use
    /// razor-ai's default `HelperServices`, which run on the render helper.
    fn audio_provider(&self, project: Arc<Project>) -> Option<Arc<dyn razor_audio::AudioProvider>> {
        let a = razor_runtime::MediaAudio::new();
        a.set_project(project);
        Some(a)
    }

    fn queue_export(&self, call: razor_ai::ExportCall) -> Result<serde_json::Value, String> {
        let (tx, rx) = channel();
        self.0.push(UiOp::Export { call, reply: tx });
        rx.recv_timeout(Duration::from_secs(30)).map_err(|_| "the editor didn't answer in time".to_string())?
    }

    fn export_jobs(&self) -> Result<serde_json::Value, String> {
        let (tx, rx) = channel();
        self.0.push(UiOp::ExportJobs { reply: tx });
        rx.recv_timeout(Duration::from_secs(30)).map_err(|_| "the editor didn't answer in time".to_string())?
    }
}

/// The panel's `AiChat` on the runner.
pub struct Chat {
    server: Arc<ToolServer>,
    runner: Runner,
    rx: Receiver<razor_ai::AiEvent>,
    shared: Arc<AiShared>,
    cfg: RunnerConfig,
    model: String,
    session: Option<String>,
    running: bool,
    streamed: bool,
    pending_error: Option<String>,
}

impl Chat {
    pub fn start(shared: Arc<AiShared>, ctx: egui::Context) -> Result<Chat, String> {
        let server = Arc::new(ToolServer::start(Arc::new(Host(shared.clone()))).map_err(|e| format!("tool server: {e}"))?);
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let work = crate::shell::paths::root().join("Claude");
        let _ = std::fs::create_dir_all(&work);
        let mut cfg = RunnerConfig::new(server.mcp_config(&exe, &["mcp".into()]), work);
        cfg.gate = Some(server.gate());
        let (runner, rx) = Self::runner(&cfg, &ctx);
        Ok(Chat { server, runner, rx, shared, cfg, model: "claude".into(), session: None, running: false, streamed: false, pending_error: None })
    }

    fn runner(cfg: &RunnerConfig, ctx: &egui::Context) -> (Runner, Receiver<razor_ai::AiEvent>) {
        let (mut r, rx) = Runner::new(cfg.clone());
        let c = ctx.clone();
        r.set_notify(move || c.request_repaint());
        (r, rx)
    }

    pub fn port(&self) -> u16 {
        self.server.port()
    }

    pub fn server(&self) -> Arc<ToolServer> {
        self.server.clone()
    }
}

fn short(s: &str) -> String {
    let one = s.lines().next().unwrap_or("").trim();
    let mut out: String = one.chars().take(48).collect();
    if one.chars().count() > 48 {
        out.push_str("...");
    }
    out
}

impl AiChat for Chat {
    fn send(&mut self, prompt: &str) {
        if self.running {
            return;
        }
        self.shared.push(UiOp::Begin(format!("{AI_UNDO_PREFIX}: {}", short(prompt))));
        let state = self.shared.editor_state.lock().clone();
        match self.runner.send(prompt, Some(&state)) {
            Ok(()) => {
                self.running = true;
                self.streamed = false;
            }
            Err(e) => {
                self.shared.push(UiOp::Abort);
                self.pending_error = Some(e);
            }
        }
    }

    fn poll(&mut self, out: &mut Vec<AiEvent>) {
        if let Some(e) = self.pending_error.take() {
            out.push(AiEvent::Error(e));
        }
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                razor_ai::AiEvent::Session { id, model, .. } => {
                    self.session = Some(id);
                    if !model.is_empty() {
                        self.model = model;
                    }
                }
                razor_ai::AiEvent::TextDelta(t) => {
                    self.streamed = true;
                    out.push(AiEvent::TextDelta(t));
                }
                razor_ai::AiEvent::Text(t) => {
                    if !self.streamed {
                        out.push(AiEvent::TextDelta(t));
                    }
                    self.streamed = false;
                }
                razor_ai::AiEvent::ToolCall { id, name, summary } => out.push(AiEvent::ToolCall { id, summary, detail: name }),
                razor_ai::AiEvent::ToolResult { id, ok, summary } => out.push(AiEvent::ToolResult { id, ok, detail: summary }),
                razor_ai::AiEvent::Done(stats) => {
                    if !stats.session_id.is_empty() {
                        self.session = Some(stats.session_id);
                    }
                    self.running = false;
                    self.shared.push(UiOp::Commit);
                    out.push(AiEvent::Done);
                }
                razor_ai::AiEvent::Error(e) => {
                    self.running = false;
                    self.shared.push(UiOp::Abort);
                    out.push(AiEvent::Error(e));
                }
                razor_ai::AiEvent::Stopped => {
                    self.running = false;
                    self.shared.push(UiOp::Abort);
                    out.push(AiEvent::Error("Stopped. The edits from this message were undone.".into()));
                }
            }
        }
    }

    fn stop(&mut self) {
        self.runner.stop();
    }

    fn running(&self) -> bool {
        self.running
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    fn new_session(&mut self) {
        if self.running {
            return;
        }
        self.runner.shutdown();
        let mut cfg = self.cfg.clone();
        cfg.resume = None;
        let (r, rx) = Self::runner(&cfg, &self.shared.ctx);
        self.runner = r;
        self.rx = rx;
        self.session = None;
    }
}

/// Queue the `export` tool's export in the Export page's queue. UI thread.
pub fn queue_export(cx: &mut crate::ctx::AppCtx, call: razor_ai::ExportCall) -> Result<serde_json::Value, String> {
    use crate::panels::hooks::{ExportRequest, ExportWhere};
    let q = cx.panels.hooks.export.as_mut().ok_or("export isn't connected in this build")?;
    let preset = q.presets().iter().find(|p| p.id == call.preset).map(|p| p.preset.clone()).ok_or_else(|| format!("no export preset {} (call export_status for the list)", call.preset))?;
    let s = cx.project.sequence(call.sequence).ok_or("no such sequence")?;
    let range = call.range.unwrap_or_else(|| match (s.mark_in, s.mark_out) {
        (Some(i), Some(o)) if o > i => razor_core::TimeRange::new(i, o),
        _ => razor_core::TimeRange::new(razor_core::Time::ZERO, s.duration()),
    });
    if range.is_empty() {
        return Err("the sequence is empty".into());
    }
    let out = call.output.clone().unwrap_or_else(|| {
        let dir = cx.project_path.as_ref().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_else(crate::shell::paths::projects_dir);
        dir.join(crate::shell::project_io::sanitize(&s.name))
    });
    let out = razor_export::export::with_extension(&out, &preset);
    let src = razor_export::SourceFormat::from(&s.settings);
    let summary = razor_export::custom::summary(&preset, &src);
    let location = if call.local { ExportWhere::Local } else { ExportWhere::Helper };
    let req = ExportRequest { preset, sequence: call.sequence, range, output: out.clone(), location, verify: false, captions: Default::default(), summary: summary.clone() };
    let project = cx.project.clone();
    let id = q.add(&project, req)?;
    let mut v = serde_json::json!({ "job": id, "output": out.display().to_string(), "settings": summary, "start": range.start.secs(), "end": range.end.secs(), "where": if call.local { "this PC" } else { "render helper" } });
    if !call.local && cx.media.helper.up() == Some(false) {
        v["note"] = serde_json::json!(format!("the render helper ({}) isn't reachable, so this job fails; ask before exporting again with local true (renders on this PC)", cx.media.helper.current_host()));
    }
    cx.status(format!("Ask AI queued an export: {}", out.display()));
    Ok(v)
}

/// The `export_status` tool: presets and jobs. UI thread.
pub fn export_jobs(cx: &mut crate::ctx::AppCtx) -> Result<serde_json::Value, String> {
    use crate::panels::hooks::JobState;
    let q = cx.panels.hooks.export.as_mut().ok_or("export isn't connected in this build")?;
    q.poll();
    let presets: Vec<_> = q.presets().iter().map(|p| serde_json::json!({ "id": p.id, "name": p.name, "group": p.group, "container": p.container })).collect();
    let jobs: Vec<_> = q
        .jobs()
        .iter()
        .map(|j| {
            let (state, progress, error) = match &j.state {
                JobState::Queued => ("queued", None, None),
                JobState::Running { progress, .. } => ("running", Some(*progress), None),
                JobState::Done => ("done", Some(1.0), None),
                JobState::Failed(e) => ("failed", None, Some(e.clone())),
                JobState::Cancelled => ("cancelled", None, None),
            };
            serde_json::json!({ "job": j.id, "name": j.name, "output": j.output.display().to_string(), "state": state, "progress": progress, "error": error, "settings": j.summary })
        })
        .collect();
    Ok(serde_json::json!({ "presets": presets, "jobs": jobs }))
}
