//! The panels' hooks (`panels/hooks.rs`) on the real crates: meters from razor-audio, scopes
//! from razor-color, the export queue from razor-export, analysis and transcripts from
//! razor-analysis, the font list from razor-templates' font database.

use crate::panels::hooks::{
    AnalysisJobs, ExportJob, ExportPreset, ExportQueue, ExportRequest, ExportWhere, FontList, JobState, Loudness, Meter, MeterSource, Picture, ScopeKind, ScopeSource,
    TranscriptSource, TranscriptState,
};
use crate::wire::render::{ExportAudio, ExportFrames, Offline};
use eframe::egui;
use eframe::egui_wgpu::RenderState;
use parking_lot::Mutex;
use razor_analysis::jobs::{JobKind, JobQueue};
use razor_core::{AnalysisKind, MediaId, Project, TrackId, Word};
use razor_engine::Presented;
use razor_gpu::{Gpu, wgpu};
use razor_runtime::{GpuFrame, Runtime};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The newest project, shared with worker threads (AI tools, analysis, export).
pub type Snapshot = Arc<Mutex<Arc<Project>>>;

// ---- meters -------------------------------------------------------------------------------

const HOLD: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Holds {
    /// Per key (None = master): held dB per channel and when it was set.
    held: HashMap<Option<TrackId>, ([f32; 2], Instant)>,
    clipped: HashMap<Option<TrackId>, bool>,
}

pub struct Meters {
    rt: Arc<Runtime<GpuFrame>>,
    holds: Mutex<Holds>,
    /// One snapshot serves every meter drawn in a frame (the mixer asks once per track).
    last: Mutex<Option<(Instant, Arc<razor_audio::MeterSnapshot>)>>,
}

/// A snapshot younger than this is reused.
const SNAPSHOT_REUSE: Duration = Duration::from_millis(8);

impl Meters {
    pub fn new(rt: Arc<Runtime<GpuFrame>>) -> Meters {
        Meters { rt, holds: Mutex::new(Holds::default()), last: Mutex::new(None) }
    }

    fn snapshot(&self) -> Option<Arc<razor_audio::MeterSnapshot>> {
        let mut g = self.last.lock();
        if let Some((at, s)) = g.as_ref() {
            if at.elapsed() < SNAPSHOT_REUSE {
                return Some(s.clone());
            }
        }
        let s = Arc::new(self.rt.program_audio().map(|a| a.output().meters())?);
        *g = Some((Instant::now(), s.clone()));
        Some(s)
    }

    fn meter(&self, key: Option<TrackId>, peak: [f32; 2]) -> Meter {
        let mut h = self.holds.lock();
        let now = Instant::now();
        let e = h.held.entry(key).or_insert((peak, now));
        for c in 0..2 {
            if peak[c] >= e.0[c] || now.duration_since(e.1) > HOLD {
                e.0[c] = peak[c];
                e.1 = now;
            }
        }
        let hold = e.0;
        let clip = h.clipped.entry(key).or_insert(false);
        if peak.iter().any(|p| *p >= 0.0) {
            *clip = true;
        }
        Meter { peak_db: peak, hold_db: hold, clipped: *clip }
    }
}

impl MeterSource for Meters {
    fn track(&self, track: TrackId) -> Option<Meter> {
        let s = self.snapshot()?;
        let t = s.tracks.iter().find(|t| t.track == track)?;
        Some(self.meter(Some(track), t.meter.peak_db))
    }
    fn master(&self) -> Option<Meter> {
        let s = self.snapshot()?;
        Some(self.meter(None, s.master.peak_db))
    }
    fn loudness(&self) -> Option<Loudness> {
        let s = self.snapshot()?;
        // Loudness range isn't measured live yet (razor-audio's offline loudness has it).
        Some(Loudness { momentary: s.momentary_lufs, short_term: s.short_term_lufs, integrated: s.integrated_lufs, range: 0.0, true_peak: s.true_peak_db })
    }
    fn reset(&mut self) {
        if let Some(a) = self.rt.program_audio() {
            a.output().reset_loudness();
        }
        let mut h = self.holds.lock();
        h.held.clear();
        h.clipped.clear();
    }
}

// ---- scopes -------------------------------------------------------------------------------

struct ScopeSlot {
    id: egui::TextureId,
    key: usize,
    size: [u32; 2],
    /// The frame key the last recorded scope pass drew (set from egui's frame).
    drawn: Arc<std::sync::atomic::AtomicUsize>,
}

struct ScopeInner {
    scopes: razor_color::Scopes,
    slots: HashMap<ScopeKind, ScopeSlot>,
}

/// Scopes of the program monitor's frame on screen.
///
/// A new frame's scope is recorded into egui's own command encoder from a paint callback, so
/// the UI thread makes no `queue.submit` of its own (one that waited on the render thread's
/// uploads cost 5 to 20 ms a frame while playing). Only the first draw at a new size submits
/// right away, to get the texture egui shows.
pub struct Scopes {
    inner: Arc<Mutex<ScopeInner>>,
    shown: Arc<Mutex<Option<Presented<GpuFrame>>>>,
    rs: RenderState,
    gpu: Gpu,
    ctx: egui::Context,
}

impl Scopes {
    pub fn new(gpu: &Gpu, rs: RenderState, shown: Arc<Mutex<Option<Presented<GpuFrame>>>>, ctx: egui::Context) -> Scopes {
        Scopes { inner: Arc::new(Mutex::new(ScopeInner { scopes: razor_color::Scopes::new(gpu), slots: HashMap::new() })), shown, rs, gpu: gpu.clone(), ctx }
    }
}

/// Encodes one scope inside egui's frame (see `Scopes`).
struct ScopeCallback {
    inner: Arc<Mutex<ScopeInner>>,
    frame: GpuFrame,
    kind: ScopeKind,
    size: [u32; 2],
    key: usize,
    drawn: Arc<std::sync::atomic::AtomicUsize>,
}

impl eframe::egui_wgpu::CallbackTrait for ScopeCallback {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _screen: &eframe::egui_wgpu::ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        _resources: &mut eframe::egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let mut g = self.inner.lock();
        g.scopes.encode(encoder, &self.frame, color_kind(self.kind), self.size[0], self.size[1]);
        self.drawn.store(self.key, std::sync::atomic::Ordering::Release);
        Vec::new()
    }

    fn paint(&self, _info: egui::PaintCallbackInfo, _pass: &mut wgpu::RenderPass<'static>, _resources: &eframe::egui_wgpu::CallbackResources) {}
}

fn color_kind(k: ScopeKind) -> razor_color::scopes::ScopeKind {
    match k {
        ScopeKind::Waveform => razor_color::scopes::ScopeKind::Waveform,
        ScopeKind::Parade => razor_color::scopes::ScopeKind::Parade,
        ScopeKind::Vectorscope => razor_color::scopes::ScopeKind::Vectorscope,
        ScopeKind::Histogram => razor_color::scopes::ScopeKind::Histogram,
    }
}

impl ScopeSource for Scopes {
    fn scope(&self, kind: ScopeKind, size: [u32; 2]) -> Picture {
        let Some(frame) = self.shown.lock().as_ref().map(|p| p.frame.clone()) else { return Picture::Unavailable };
        let key = Arc::as_ptr(&frame.0) as usize;
        let size = [size[0].clamp(16, 2048), size[1].clamp(16, 2048)];
        let mut g = self.inner.lock();
        if let Some(s) = g.slots.get_mut(&kind) {
            if s.size == size {
                if s.key != key || s.drawn.load(std::sync::atomic::Ordering::Acquire) != key {
                    // Same texture, new frame: draw it inside egui's frame.
                    s.key = key;
                    let cb = ScopeCallback { inner: self.inner.clone(), frame, kind, size, key, drawn: s.drawn.clone() };
                    let at = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1.0, 1.0));
                    self.ctx.layer_painter(egui::LayerId::background()).add(eframe::egui_wgpu::Callback::new_paint_callback(at, cb));
                }
                return Picture::Ready { texture: s.id, size };
            }
        }
        let mut enc = self.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("razor scopes") });
        let view = g.scopes.encode(&mut enc, &frame, color_kind(kind), size[0], size[1]).clone();
        self.gpu.queue.submit([enc.finish()]);
        let id = {
            let mut r = self.rs.renderer.write();
            match g.slots.get(&kind) {
                Some(s) => {
                    r.update_egui_texture_from_wgpu_texture(&self.rs.device, &view, wgpu::FilterMode::Linear, s.id);
                    s.id
                }
                None => r.register_native_texture(&self.rs.device, &view, wgpu::FilterMode::Linear),
            }
        };
        g.slots.insert(kind, ScopeSlot { id, key, size, drawn: Arc::new(std::sync::atomic::AtomicUsize::new(key)) });
        Picture::Ready { texture: id, size }
    }
}

// ---- export -------------------------------------------------------------------------------

fn panel_preset(p: &razor_export::Preset) -> ExportPreset {
    use razor_export::preset::OutputSize;
    let (mut width, mut height, mut rate, mut video_codec, mut video_kbps) = (0, 0, None, String::new(), 0);
    if let Some(v) = &p.video {
        video_codec = format!("{:?}", v.codec).to_lowercase();
        if let OutputSize::Exact { width: w, height: h } = v.size {
            (width, height) = (w, h);
        }
        rate = v.rate;
        if let razor_export::preset::RateControl::Crf { max_kbps, .. } = &v.rate_control {
            video_kbps = max_kbps.unwrap_or(0);
        }
    }
    let (mut audio_codec, mut audio_kbps, mut sample_rate) = (String::new(), 0, 48000);
    if let Some(a) = &p.audio {
        audio_codec = format!("{:?}", a.codec).to_lowercase();
        audio_kbps = a.bitrate_kbps.unwrap_or(0);
        sample_rate = a.sample_rate.unwrap_or(48000);
    }
    ExportPreset {
        id: p.id.clone(),
        name: p.name.clone(),
        group: p.group.clone(),
        container: p.container.extension().to_string(),
        video_codec,
        width,
        height,
        rate,
        video_kbps,
        audio_codec,
        audio_kbps,
        sample_rate,
    }
}

/// razor-export's queue. Every job renders here for now: helper export (razor-cli on the
/// render helper through `razor_export::helper`) is the next step, so a job asked for the
/// helper says it ran on this PC.
pub struct Export {
    queue: razor_export::ExportQueue,
    presets: Vec<razor_export::Preset>,
    shown: Vec<ExportPreset>,
    jobs: Vec<ExportJob>,
    outputs: HashMap<u64, PathBuf>,
    gpu: Gpu,
    ctx: egui::Context,
}

impl Export {
    pub fn new(gpu: &Gpu, ctx: egui::Context) -> Export {
        let presets: Vec<razor_export::Preset> = razor_export::preset::builtin().into_iter().filter(|p| p.validate().is_ok()).collect();
        let shown = presets.iter().map(panel_preset).collect();
        Export { queue: razor_export::ExportQueue::new(), presets, shown, jobs: Vec::new(), outputs: HashMap::new(), gpu: gpu.clone(), ctx }
    }

    fn refresh(&mut self) {
        use razor_export::queue::JobState as Q;
        let busy = self.queue.jobs().iter().any(|j| matches!(j.state, Q::Queued | Q::Running));
        self.jobs = self
            .queue
            .jobs()
            .into_iter()
            .map(|j| ExportJob {
                id: j.id,
                name: j.name.clone(),
                output: self.outputs.get(&j.id).cloned().unwrap_or_default(),
                location: ExportWhere::Local,
                state: match j.state {
                    Q::Queued => JobState::Queued,
                    Q::Running => JobState::Running { progress: j.progress.as_ref().map(|p| p.fraction() as f32).unwrap_or(0.0), eta_secs: j.progress.as_ref().and_then(|p| p.eta_secs).map(|e| e as f32) },
                    Q::Done => JobState::Done,
                    Q::Failed => JobState::Failed(j.error.clone().unwrap_or_else(|| "failed".into())),
                    Q::Cancelled => JobState::Cancelled,
                },
            })
            .collect();
        if busy {
            self.ctx.request_repaint_after(Duration::from_millis(200));
        }
    }
}

impl ExportQueue for Export {
    fn presets(&self) -> &[ExportPreset] {
        &self.shown
    }

    fn add(&mut self, project: &Project, req: ExportRequest) -> Result<u64, String> {
        let preset = self.presets.iter().find(|p| p.id == req.preset).cloned().ok_or_else(|| format!("no preset {:?}", req.preset))?;
        if req.output.as_os_str().is_empty() {
            return Err("choose an output file".into());
        }
        if let Some(d) = req.output.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let seq = req.sequence;
        let project = Arc::new(project.clone());
        let spec = razor_export::ExportSpec { sequence: Some(seq), preset, range: Some(req.range), output: req.output.clone(), verify: Some(Default::default()), captions: Default::default() };
        let gpu = self.gpu.clone();
        let ctx = self.ctx.clone();
        let mut name = req.output.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Export".into());
        if req.location == ExportWhere::Helper {
            name.push_str(" (rendered here: helper export comes next)");
        }
        let id = self.queue.push(
            name,
            Box::new(move |cancel, progress| {
                let mut frames = ExportFrames(Offline::new(&gpu, project.clone(), seq));
                let mut audio = ExportAudio::new(project.clone(), seq);
                let mut tick = |p: &razor_export::Progress| {
                    progress(p);
                    ctx.request_repaint();
                };
                let r = razor_export::export_sequence(
                    &project,
                    &spec,
                    Some(&mut frames),
                    audio.as_mut().map(|a| a as &mut dyn razor_export::AudioRenderer),
                    cancel,
                    &mut tick,
                );
                ctx.request_repaint();
                r
            }),
        );
        self.outputs.insert(id, req.output);
        self.refresh();
        Ok(id)
    }

    fn jobs(&self) -> &[ExportJob] {
        &self.jobs
    }

    fn cancel(&mut self, job: u64) {
        self.queue.cancel(job);
        self.refresh();
    }

    fn clear_finished(&mut self) {
        self.queue.clear_finished();
        self.refresh();
    }

    fn poll(&mut self) {
        self.refresh();
    }
}

// ---- analysis -----------------------------------------------------------------------------

pub fn job_kind(k: AnalysisKind) -> Option<JobKind> {
    Some(match k {
        AnalysisKind::Transcript => JobKind::transcript(),
        AnalysisKind::Silences => JobKind::Silences,
        AnalysisKind::Scenes => JobKind::Scenes,
        AnalysisKind::Beats => JobKind::Beats,
        AnalysisKind::Loudness => JobKind::Loudness,
        AnalysisKind::Stabilize => JobKind::Stabilize,
        AnalysisKind::ColorStats => JobKind::ColorStats,
        AnalysisKind::Subject => JobKind::Subject,
        // Built locally by the visuals cache.
        AnalysisKind::Waveform | AnalysisKind::Thumbnails => return None,
    })
}

/// Analysis jobs. Helper jobs (transcripts, proxies, scenes, stabilize) are only sent when the
/// render helper answered at startup; without it they're skipped quietly.
pub struct Analysis {
    pub queue: Arc<JobQueue>,
    /// The render helper answered (set by a startup check off the UI thread).
    pub helper: std::sync::atomic::AtomicBool,
    pub snapshot: Snapshot,
}

impl Analysis {
    pub fn helper_up(&self) -> bool {
        self.helper.load(std::sync::atomic::Ordering::Relaxed) || self.queue.helper_online()
    }

    pub fn submit(&self, media: MediaId, kind: JobKind) -> bool {
        if kind.lane() == razor_analysis::jobs::Lane::Helper && !self.helper_up() {
            return false;
        }
        let p = self.snapshot.lock().clone();
        let Some(m) = p.media(media) else { return false };
        self.queue.submit(m, kind);
        true
    }

    /// What a fresh import gets: `JobQueue::submit_import`'s set, minus helper work when the
    /// helper is away.
    /// Queue the analysis jobs for newly imported media. Runs off the UI thread (Wire's
    /// on_import): submitting can check old outputs on disk under the queue's lock.
    pub fn on_import_media(&self, media: &[razor_core::MediaItem]) -> usize {
        let mut n = 0;
        for m in media {
            if self.helper_up() {
                n += self.queue.submit_import(m).len();
                continue;
            }
            let mut kinds = Vec::new();
            if m.info.has_audio() {
                kinds.extend([JobKind::Silences, JobKind::Loudness, JobKind::Beats]);
            }
            if m.info.has_video() {
                kinds.push(JobKind::ColorStats);
            }
            for k in kinds {
                if k.lane() == razor_analysis::jobs::Lane::Local {
                    self.queue.submit(m, k);
                    n += 1;
                }
            }
        }
        n
    }
}

pub struct AnalysisHook(pub Arc<Analysis>);

impl AnalysisJobs for AnalysisHook {
    fn request(&mut self, media: MediaId, kind: AnalysisKind) {
        if let Some(k) = job_kind(kind) {
            self.0.submit(media, k);
        }
    }
    fn make_proxy(&mut self, media: MediaId) {
        self.0.submit(media, JobKind::Proxy);
    }
}

// ---- transcripts --------------------------------------------------------------------------

pub struct Transcripts {
    analysis: Arc<Analysis>,
    loaded: HashMap<MediaId, (String, Result<Vec<Word>, String>)>,
    /// Transcript files being read on a worker, by the path asked for.
    loading: HashMap<MediaId, String>,
    inbox: Arc<Mutex<Vec<(MediaId, String, Result<Vec<Word>, String>)>>>,
    /// Bumped by the worker when a file lands, so the panel asks again.
    generation: Arc<std::sync::atomic::AtomicU64>,
    /// cache_dir for the project's cache setting (it checks the disk, so not every call).
    cache: Option<(String, PathBuf)>,
    ctx: egui::Context,
}

impl Transcripts {
    pub fn new(analysis: Arc<Analysis>, ctx: egui::Context) -> Transcripts {
        Transcripts { analysis, loaded: HashMap::new(), loading: HashMap::new(), inbox: Default::default(), generation: Default::default(), cache: None, ctx }
    }
}

impl TranscriptSource for Transcripts {
    /// Never reads the disk on the caller's thread: a transcript file that isn't loaded yet
    /// is read and parsed on a worker, and reads as Pending until it lands.
    fn words(&mut self, media: MediaId) -> TranscriptState<'_> {
        for (m, key, r) in self.inbox.lock().drain(..) {
            if self.loading.get(&m) == Some(&key) {
                self.loading.remove(&m);
            }
            self.loaded.insert(m, (key, r));
        }
        let p = self.analysis.snapshot.lock().clone();
        let done = p.media(media).and_then(|m| m.analysis_done(AnalysisKind::Transcript)).map(|s| {
            let path = PathBuf::from(s);
            if path.is_absolute() {
                return path;
            }
            if self.cache.as_ref().map(|c| c.0 != p.settings.cache_dir).unwrap_or(true) {
                self.cache = Some((p.settings.cache_dir.clone(), crate::wire::cache_dir(&p)));
            }
            self.cache.as_ref().map(|c| c.1.join(&path)).unwrap_or(path)
        });
        if let Some(path) = done {
            let key = path.to_string_lossy().into_owned();
            if self.loaded.get(&media).map(|e| e.0 == key).unwrap_or(false) {
                return match &self.loaded[&media].1 {
                    Ok(w) => TranscriptState::Ready(w),
                    Err(e) => TranscriptState::Failed(e),
                };
            }
            if self.loading.get(&media) != Some(&key) {
                self.loading.insert(media, key.clone());
                let (inbox, generation, ctx) = (self.inbox.clone(), self.generation.clone(), self.ctx.clone());
                let _ = std::thread::Builder::new().name("razor-transcript-load".into()).spawn(move || {
                    let r = std::fs::read_to_string(&path)
                        .map_err(|e| e.to_string())
                        .and_then(|s| serde_json::from_str::<razor_analysis::Transcript>(&s).map_err(|e| e.to_string()))
                        .map(|t| t.to_core_words());
                    inbox.lock().push((media, key, r));
                    generation.fetch_add(1, std::sync::atomic::Ordering::Release);
                    ctx.request_repaint();
                });
            }
            return TranscriptState::Pending;
        }
        let pending = self.analysis.queue.any(|j| j.media.id == media && matches!(j.kind, JobKind::Transcript { .. }) && !j.state.is_finished());
        if pending { TranscriptState::Pending } else { TranscriptState::Missing }
    }
    fn generation(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::Acquire)
    }
}

// ---- fonts --------------------------------------------------------------------------------

pub struct Fonts(Vec<String>);

impl Fonts {
    /// Families in razor-templates' font database (system fonts plus SF Pro from F:). Loads
    /// once, on a worker thread the first time; until then the list is empty.
    pub fn load() -> Fonts {
        let mut v: Vec<String> = razor_templates::fonts::FontMeasure::shared().with(|fs| fs.db().faces().filter_map(|f| f.families.first().map(|n| n.0.clone())).collect());
        v.sort();
        v.dedup();
        Fonts(v)
    }
}

impl FontList for Fonts {
    fn families(&self) -> &[String] {
        &self.0
    }
}
