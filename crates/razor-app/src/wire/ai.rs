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
    /// `queue_export`: build the razor-export preset and queue it like the Export page does.
    Export { spec: razor_ai::ExportSpec, reply: Sender<Result<razor_ai::QueuedExport, String>> },
    /// `export_queue`: the presets and jobs as JSON.
    ExportQueue { reply: Sender<Result<serde_json::Value, String>> },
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

    fn queue_export(&self, spec: razor_ai::ExportSpec) -> Result<razor_ai::QueuedExport, String> {
        let (tx, rx) = channel();
        self.0.push(UiOp::Export { spec, reply: tx });
        rx.recv_timeout(Duration::from_secs(30)).map_err(|_| "the editor didn't answer in time".to_string())?
    }

    fn export_queue(&self) -> Result<serde_json::Value, String> {
        let (tx, rx) = channel();
        self.0.push(UiOp::ExportQueue { reply: tx });
        rx.recv_timeout(Duration::from_secs(30)).map_err(|_| "the editor didn't answer in time".to_string())?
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

/// The export queue's presets and jobs for `export_queue`.
pub fn export_queue_json(q: &dyn crate::panels::hooks::ExportQueue) -> serde_json::Value {
    use crate::panels::hooks::JobState;
    let presets: Vec<serde_json::Value> = q.presets().iter().map(|p| serde_json::json!({"id": p.id, "name": p.name, "group": p.group, "container": p.container})).collect();
    let jobs: Vec<serde_json::Value> = q
        .jobs()
        .iter()
        .map(|j| {
            let state = match &j.state {
                JobState::Queued => "queued".to_string(),
                JobState::Running { progress, .. } => format!("running {:.0}%", progress * 100.0),
                JobState::Done => "done".into(),
                JobState::Failed(e) => format!("failed: {e}"),
                JobState::Cancelled => "cancelled".into(),
            };
            serde_json::json!({"id": j.id, "name": j.name, "output": j.output.to_string_lossy(), "state": state, "settings": j.summary, "where": if j.location == crate::panels::hooks::ExportWhere::Helper { "render helper" } else { "this PC" }})
        })
        .collect();
    serde_json::json!({"presets": presets, "jobs": jobs})
}

/// Turn Ask AI's export settings into the Export page's request: start from the preset, apply
/// each field through razor-export's custom settings rules, then refuse anything its checks
/// call an error.
pub fn export_request(project: &razor_core::Project, project_path: Option<&std::path::Path>, presets: &[crate::panels::hooks::ExportPreset], spec: &razor_ai::ExportSpec) -> Result<(crate::panels::hooks::ExportRequest, Vec<String>), String> {
    use crate::panels::hooks::{CaptionChoice, ExportRequest, ExportWhere};
    use razor_export::custom::{self, Severity};
    use razor_export::preset::{AudioCodec, Container, Fit, LoudnessTarget, OutputSize, RateControl, VideoCodec};
    let s = project.sequence(spec.sequence).ok_or("that sequence is gone")?;
    let base_id = spec.preset.as_deref().unwrap_or("youtube_1080p");
    let mut p = presets.iter().find(|x| x.id == base_id).map(|x| x.preset.clone()).ok_or_else(|| {
        let ids: Vec<&str> = presets.iter().map(|x| x.id.as_str()).collect();
        format!("no export preset {base_id}; presets: {}", ids.join(", "))
    })?;
    if spec.preset.is_none() {
        // No preset asked for: the sequence's own size, not the preset's.
        if let Some(v) = p.video.as_mut() {
            v.size = OutputSize::Sequence;
        }
    }
    if let Some(c) = &spec.container {
        let c = match c.as_str() {
            "mp4" => Container::Mp4,
            "mov" => Container::Mov,
            "mkv" => Container::Mkv,
            "webm" => Container::Webm,
            "gif" => Container::Gif,
            "png" => Container::Png,
            "wav" => Container::Wav,
            "mp3" => Container::Mp3,
            "m4a" => Container::M4a,
            "flac" => Container::Flac,
            x => return Err(format!("unknown container {x}")),
        };
        custom::set_container(&mut p, c);
    }
    if let Some(vc) = &spec.video_codec {
        let codec = match vc.as_str() {
            "h264" => VideoCodec::H264,
            "h265" => VideoCodec::H265,
            "prores" => VideoCodec::ProRes,
            "dnxhr" => VideoCodec::Dnxhr,
            "vp9" => VideoCodec::Vp9,
            "av1" => VideoCodec::Av1,
            "gif" => VideoCodec::Gif,
            "png" => VideoCodec::Png,
            x => return Err(format!("unknown video codec {x}")),
        };
        if !custom::codec_fits(p.container, codec) {
            return Err(format!("{} can't carry {vc}", p.container.extension()));
        }
        let v = p.video.as_mut().ok_or("that container is audio only")?;
        custom::set_video_codec(v, codec);
    }
    let wants_video = spec.size.is_some() || spec.fps.is_some() || spec.crf.is_some() || spec.video_kbps.is_some();
    if wants_video && p.video.is_none() {
        return Err(format!("{} is audio only; leave out the video settings", p.container.extension()));
    }
    if let Some(v) = p.video.as_mut() {
        if let Some((w, h)) = spec.size {
            v.size = OutputSize::Exact { width: w, height: h };
            v.fit = match spec.fit.as_deref() {
                Some("fill") => Fit::Fill,
                Some("stretch") => Fit::Stretch,
                _ => Fit::Letterbox,
            };
        }
        if let Some(f) = spec.fps {
            v.rate = Some(razor_core::Rate::from_f64(f));
        }
        if let Some(c) = spec.crf {
            v.rate_control = RateControl::Crf { crf: c as f32, max_kbps: None, buffer_kbps: None };
        }
        if let Some(k) = spec.video_kbps {
            v.rate_control = RateControl::Bitrate { kbps: k, max_kbps: None, buffer_kbps: None };
        }
    }
    match spec.audio_codec.as_deref() {
        Some("none") => {
            if !p.container.has_video() {
                return Err("an audio file needs sound".into());
            }
            p.audio = None;
        }
        Some(a) => {
            let codec = match a {
                "aac" => AudioCodec::Aac,
                "mp3" => AudioCodec::Mp3,
                "opus" => AudioCodec::Opus,
                "pcm16" => AudioCodec::Pcm16,
                "pcm24" => AudioCodec::Pcm24,
                "flac" => AudioCodec::Flac,
                x => return Err(format!("unknown audio codec {x}")),
            };
            if !p.container.has_audio() {
                return Err(format!("{} can't carry sound", p.container.extension()));
            }
            let au = p.audio.get_or_insert_with(|| custom::default_audio(codec));
            custom::set_audio_codec(au, codec);
        }
        None => {}
    }
    if spec.audio_kbps.is_some() || spec.sample_rate.is_some() || spec.channels.is_some() || spec.loudness_lufs.is_some() {
        let au = p.audio.as_mut().ok_or("this export has no sound to set")?;
        if let Some(k) = spec.audio_kbps {
            au.bitrate_kbps = Some(k);
        }
        if let Some(r) = spec.sample_rate {
            au.sample_rate = Some(r);
        }
        if let Some(c) = spec.channels {
            au.channels = Some(c);
        }
        if let Some(l) = spec.loudness_lufs {
            au.normalize = Some(LoudnessTarget::new(l));
        }
    }
    if p.video.as_ref().map(|v| v.codec == VideoCodec::H264Amf).unwrap_or(false) {
        // FreeCast may hold the only AMF session: Ask AI never picks the hardware encoder.
        custom::set_video_codec(p.video.as_mut().unwrap(), VideoCodec::H264);
    }
    let changed = spec.container.is_some() || spec.video_codec.is_some() || wants_video || spec.audio_codec.is_some() || spec.audio_kbps.is_some() || spec.sample_rate.is_some() || spec.channels.is_some() || spec.loudness_lufs.is_some();
    if changed {
        p.id = String::new();
        p.name = format!("{} (Ask AI)", p.name);
        p.group = String::new();
    }
    let src = razor_export::SourceFormat::from(&s.settings);
    let issues = custom::issues(&p, &src);
    let errors: Vec<String> = issues.iter().filter(|i| i.severity == Severity::Error).map(|i| i.text.clone()).collect();
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    p.validate().map_err(|e| e.to_string())?;
    let warnings: Vec<String> = issues.iter().filter(|i| i.severity == Severity::Warning).map(|i| i.text.clone()).collect();
    let range = spec.range.unwrap_or_else(|| razor_core::TimeRange::new(razor_core::Time::ZERO, s.duration()));
    let stem: String = s.name.chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '_' }).collect();
    let out = match &spec.output {
        Some(o) => o.clone(),
        None => crate::panels::export::default_folder(project_path, crate::shell::paths::exports_dir().or_else(|| directories::UserDirs::new().and_then(|u| u.video_dir().map(std::path::Path::to_path_buf))), directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf())).join(stem.trim()),
    };
    let output = razor_export::export::with_extension(&out, &p);
    let summary = custom::summary(&p, &src);
    let req = ExportRequest {
        preset: p,
        sequence: spec.sequence,
        range,
        output,
        location: if spec.local { ExportWhere::Local } else { ExportWhere::Helper },
        verify: true,
        captions: CaptionChoice { sidecar: spec.caption_sidecar, burn_in: spec.burn_in_captions },
        summary,
    };
    Ok((req, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::hooks::{ExportPreset, ExportWhere};
    use razor_export::preset::{AudioCodec, Container, OutputSize, RateControl, VideoCodec};

    fn spec(seq: SequenceId) -> razor_ai::ExportSpec {
        razor_ai::ExportSpec {
            sequence: seq,
            range: None,
            preset: None,
            output: Some("/tmp/ai-export/teaser".into()),
            container: None,
            video_codec: None,
            size: None,
            fit: None,
            fps: None,
            crf: None,
            video_kbps: None,
            audio_codec: None,
            audio_kbps: None,
            sample_rate: None,
            channels: None,
            loudness_lufs: None,
            local: false,
            burn_in_captions: None,
            caption_sidecar: false,
        }
    }

    #[test]
    fn ask_ai_export_settings_become_an_export_request() {
        let p = Project::new("Export");
        let seq = p.active_sequence.unwrap();
        let presets: Vec<ExportPreset> = razor_export::preset::builtin().iter().map(ExportPreset::new).collect();
        // Defaults: H.264 MP4 at the sequence size, on the helper.
        let (req, _) = export_request(&p, None, &presets, &spec(seq)).unwrap();
        assert_eq!(req.preset.container, Container::Mp4);
        assert_eq!(req.preset.video.as_ref().unwrap().codec, VideoCodec::H264);
        assert_eq!(req.preset.video.as_ref().unwrap().size, OutputSize::Sequence);
        assert_eq!(req.location, ExportWhere::Helper);
        assert_eq!(req.output, std::path::PathBuf::from("/tmp/ai-export/teaser.mp4"));
        // Custom: H.265 in MKV, 1280x720, CRF 26, Opus 160k, local.
        let mut s = spec(seq);
        s.container = Some("mkv".into());
        s.video_codec = Some("h265".into());
        s.size = Some((1280, 720));
        s.crf = Some(26.0);
        s.audio_codec = Some("opus".into());
        s.audio_kbps = Some(160);
        s.local = true;
        let (req, _) = export_request(&p, None, &presets, &s).unwrap();
        let v = req.preset.video.as_ref().unwrap();
        assert_eq!((req.preset.container, v.codec, v.size), (Container::Mkv, VideoCodec::H265, OutputSize::Exact { width: 1280, height: 720 }));
        assert!(matches!(v.rate_control, RateControl::Crf { crf, .. } if crf == 26.0));
        let a = req.preset.audio.as_ref().unwrap();
        assert_eq!((a.codec, a.bitrate_kbps), (AudioCodec::Opus, Some(160)));
        assert_eq!(req.location, ExportWhere::Local);
        assert!(req.output.to_string_lossy().ends_with(".mkv"));
        // Audio only WAV; refusals.
        let mut s = spec(seq);
        s.container = Some("wav".into());
        let (req, _) = export_request(&p, None, &presets, &s).unwrap();
        assert!(req.preset.video.is_none());
        s.size = Some((640, 360));
        assert!(export_request(&p, None, &presets, &s).unwrap_err().contains("audio only"));
        let mut s = spec(seq);
        s.preset = Some("nope".into());
        assert!(export_request(&p, None, &presets, &s).unwrap_err().contains("no export preset nope"));
    }
}
