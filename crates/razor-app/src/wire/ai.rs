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

    /// auto_color and match_color measure clips drawn alone by an offline renderer of their
    /// own, the same frames the Color page's buttons measure.
    fn color_frames(&self, project: Arc<Project>) -> Option<Box<dyn razor_color::auto::FrameSource + Send>> {
        let seq = project.active_sequence.or_else(|| project.sequences.first().map(|s| s.id))?;
        Some(Box::new(super::grade::AppFrames::new(&self.0.gpu, project, seq)))
    }

    /// normalize_loudness measures the mix with the same decoder export uses (audio only, light
    /// on the CPU). Voiceover, search, masks, reframe detection and AI audio renders use
    /// razor-ai's default `HelperServices`, which run on the render helper.
    fn audio_provider(&self, project: Arc<Project>) -> Option<Arc<dyn razor_audio::AudioProvider>> {
        let a = razor_runtime::MediaAudio::new();
        a.set_project(project);
        Some(a)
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
