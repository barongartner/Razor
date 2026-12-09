//! The shell wired to the real crates: one shared GPU device (razor-gpu, also eframe's), the
//! playback runtime (razor-runtime: razor-engine, razor-media decode, razor-audio output) with
//! razor-render as its compositor, the monitors, clip thumbnails and waveforms, every panel
//! hook, analysis jobs and Ask AI. `install` runs once at startup; `tick` once per UI frame.

pub mod ai;
pub mod gpu;
pub mod hooks;
pub mod monitor;
pub mod perf;
pub mod render;
pub mod script;
pub mod visuals;

use crate::app::RazorApp;
use crate::shell::import::MediaProber;
use parking_lot::Mutex;
use razor_core::{MediaId, MediaInfo, Project, SequenceId};
use razor_engine::Presented;
use razor_gpu::{Gpu, GpuContext};
use razor_runtime::{GpuFrame, Runtime, RuntimeConfig};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;

/// Import probes with razor-media in-process (no ffprobe processes).
pub struct Prober;

impl MediaProber for Prober {
    fn name(&self) -> &str {
        "razor-media"
    }
    fn probe(&self, path: &Path) -> Result<MediaInfo, String> {
        razor_media::probe(path).map_err(|e| e.to_string())
    }
}

/// Where thumbnails, waveforms and analysis go: the project's cache folder when its drive is
/// there (F:\Space\Razor\Cache on Baron's PC), else Razor's own folder.
pub fn cache_dir(p: &Project) -> PathBuf {
    let c = PathBuf::from(&p.settings.cache_dir);
    if c.is_absolute() && (c.exists() || c.parent().map(|d| d.exists()).unwrap_or(false)) {
        return c;
    }
    crate::shell::paths::root().join("Cache")
}

pub struct Wire {
    pub rt: Arc<Runtime<GpuFrame>>,
    pub visuals: visuals::Visuals,
    pub snapshot: hooks::Snapshot,
    /// The program frame on screen (the monitor sets it; scopes read it).
    pub shown: Arc<Mutex<Option<Presented<GpuFrame>>>>,
    pub analysis: Option<Arc<hooks::Analysis>>,
    analysis_events: Option<crossbeam_channel::Receiver<razor_analysis::jobs::JobEvent>>,
    pub ai: Option<Arc<ai::AiShared>>,
    /// razor-ai's tool server (what Claude calls), for the scripted self-test.
    pub tools: Option<Arc<razor_ai::ToolServer>>,
    fonts: Option<Receiver<hooks::Fonts>>,
    rev: u64,
    seq: Option<SequenceId>,
    pub cache: PathBuf,
    /// Last state seen per analysis job.
    job_states: std::collections::HashMap<razor_analysis::jobs::JobId, razor_analysis::jobs::JobState>,
    /// What the Ask AI editor state was last built from.
    ai_state_key: Option<(SequenceId, razor_core::Time, u64, Vec<razor_core::ItemId>)>,
}

/// Connect everything. Without a wgpu render state (no GPU at all) the shell keeps its
/// "not connected" placeholders.
pub fn install(app: &mut RazorApp, cc: &eframe::CreationContext<'_>, shared: Option<GpuContext>) {
    let Some(rs) = cc.wgpu_render_state.clone() else {
        eprintln!("Razor: no wgpu render state; preview, scopes and export are off");
        return;
    };
    let ctx = cc.egui_ctx.clone();
    let gpu = match shared {
        Some(c) => c.gpu,
        // eframe made its own device (razor-gpu couldn't open one): share that instead.
        None => Gpu { device: rs.device.clone(), queue: rs.queue.clone(), adapter_info: Arc::new(rs.adapter.get_info()) },
    };
    let snapshot: hooks::Snapshot = Arc::new(Mutex::new(Arc::new(app.cx.project.clone())));
    let cache = cache_dir(&app.cx.project);
    let _ = std::fs::create_dir_all(&cache);

    // Playback: razor-runtime with razor-render as the compositor.
    let mut cfg = RuntimeConfig::default();
    if std::env::var_os("RAZOR_MUTE").is_some() {
        cfg.mute = true;
    }
    let rt: Arc<Runtime<GpuFrame>> = Arc::new(Runtime::new(cfg));
    rt.set_compositor(razor_runtime::GpuCompositor::new(&gpu));
    let shown = Arc::new(Mutex::new(None));
    let mut mon = monitor::EngineMonitor::new(rt.clone(), rs.clone(), ctx.clone(), gpu.describe());
    mon.shown_out = Some(shown.clone());
    app.engine = Some(Box::new(mon));
    app.prober = Some(Arc::new(Prober));

    // Thumbnails and waveforms.
    let vis = visuals::Visuals::new(ctx.clone());
    vis.sync(&app.cx.project, &cache);
    app.visuals = Box::new(vis.clone());

    // Analysis: local jobs here, helper jobs only when the helper answers.
    let helper_cfg = razor_analysis::HelperConfig::detect();
    let (analysis, analysis_events) = match razor_analysis::jobs::JobQueue::open(cache.join("Analysis"), Some(helper_cfg.clone())) {
        Ok(q) => {
            let ev = q.events();
            let a = Arc::new(hooks::Analysis { queue: Arc::new(q), helper: Default::default(), snapshot: snapshot.clone() });
            let a2 = a.clone();
            let _ = std::thread::Builder::new().name("razor-helper-check".into()).spawn(move || {
                let addr = format!("{}:22", helper_cfg.host);
                let up = addr.parse().ok().map(|a| std::net::TcpStream::connect_timeout(&a, std::time::Duration::from_millis(1500)).is_ok()).unwrap_or(false);
                a2.helper.store(up, Ordering::Relaxed);
                eprintln!("Razor: render helper {} {}", helper_cfg.host, if up { "is up" } else { "isn't reachable; helper jobs are skipped" });
            });
            (Some(a), Some(ev))
        }
        Err(e) => {
            eprintln!("Razor: analysis queue didn't open: {e}");
            (None, None)
        }
    };

    // Ask AI.
    let ai_shared = ai::AiShared::new(snapshot.clone(), ctx.clone(), gpu.clone());
    let chat = match ai::Chat::start(ai_shared.clone(), ctx.clone()) {
        Ok(c) => {
            eprintln!("Razor: Ask AI tool server on 127.0.0.1:{}", c.port());
            Some(c)
        }
        Err(e) => {
            eprintln!("Razor: Ask AI is off: {e}");
            None
        }
    };

    // Fonts load off the UI thread.
    let (ftx, frx) = std::sync::mpsc::channel();
    let c2 = ctx.clone();
    let _ = std::thread::Builder::new().name("razor-fonts".into()).spawn(move || {
        let _ = ftx.send(hooks::Fonts::load());
        c2.request_repaint();
    });

    let tools = chat.as_ref().map(|c| c.server());
    let h = &mut app.cx.panels.hooks;
    h.frames = Some(Box::new(vis.clone()));
    h.scopes = Some(Box::new(hooks::Scopes::new(&gpu, rs.clone(), shown.clone(), ctx.clone())));
    h.meters = Some(Box::new(hooks::Meters::new(rt.clone())));
    h.export = Some(Box::new(hooks::Export::new(&gpu, ctx.clone())));
    if let Some(a) = &analysis {
        h.analysis = Some(Box::new(hooks::AnalysisHook(a.clone())));
        h.transcripts = Some(Box::new(hooks::Transcripts::new(a.clone(), ctx.clone())));
    }
    h.ai = chat.map(|c| Box::new(c) as Box<dyn crate::panels::hooks::AiChat>);

    app.wire = Some(Wire {
        rt,
        visuals: vis,
        snapshot,
        shown,
        analysis,
        analysis_events,
        ai: Some(ai_shared),
        tools,
        fonts: Some(frx),
        rev: u64::MAX,
        seq: None,
        cache,
        ai_state_key: None,
        job_states: Default::default(),
    });
}

impl Wire {
    /// After an import: analysis jobs and thumbnails/waveforms for the new media.
    pub fn on_import(&self, p: &Project, ids: &[MediaId]) {
        self.visuals.sync(p, &self.cache);
        if let Some(a) = &self.analysis {
            let a = a.clone();
            let media: Vec<razor_core::MediaItem> = ids.iter().filter_map(|id| p.media(*id).cloned()).collect();
            let _ = std::thread::Builder::new().name("razor-analysis-submit".into()).spawn(move || {
                let n = a.on_import_media(&media);
                if n > 0 {
                    eprintln!("Razor: queued {n} analysis jobs");
                }
            });
        }
    }
}

/// Once per UI frame, after the panels and commands ran.
pub fn tick(app: &mut RazorApp) {
    let Some(w) = app.wire.as_mut() else { return };

    // Ask AI edits, in the order the tools made them.
    if let Some(ai) = &w.ai {
        let ops = std::mem::take(&mut *ai.ops.lock());
        for op in ops {
            match op {
                ai::UiOp::Begin(label) => app.cx.history.begin(label, &app.cx.project),
                ai::UiOp::Edit { label, edit, reply } => {
                    let r = if app.cx.history.in_transaction() {
                        let r = edit(&mut app.cx.project);
                        if r.is_ok() {
                            // Inside the open transaction the revision doesn't move on its
                            // own; bump it so the monitors and tools see the edit now.
                            app.cx.project.revision += 1;
                        }
                        r
                    } else {
                        app.cx.history.apply(label, &mut app.cx.project, edit)
                    };
                    if let Ok(a) = &r {
                        app.cx.highlight.extend(a.touched.iter().copied());
                    }
                    let _ = reply.send(r);
                }
                ai::UiOp::Commit => {
                    app.cx.history.commit(&mut app.cx.project);
                }
                ai::UiOp::Abort => {
                    if app.cx.history.in_transaction() {
                        app.cx.history.abort(&mut app.cx.project);
                    }
                }
            }
            app.cx.prune_selection();
        }
        // Rebuilt only when something in it changed (it runs every frame).
        let same = w.ai_state_key.as_ref().map(|k| k.0 == app.cx.seq && k.1 == app.cx.playhead && k.2 == app.cx.project.revision && k.3 == app.cx.selection.items).unwrap_or(false);
        if !same {
            let s = app.cx.sequence();
            let state = format!(
                "sequence: {} ({})\nplayhead: {:.3} s\nselected items: {}",
                s.name,
                app.cx.seq,
                app.cx.playhead.secs(),
                if app.cx.selection.items.is_empty() { "none".to_string() } else { app.cx.selection.items.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", ") }
            );
            *ai.editor_state.lock() = state;
            w.ai_state_key = Some((app.cx.seq, app.cx.playhead, app.cx.project.revision, app.cx.selection.items.clone()));
        }
    }

    // Analysis results land in the project as cache, not as an edit (undo must not lose them).
    // Progress events (4 a second per running job) don't change what lands in the project;
    // only a job whose state moved does.
    if let (Some(a), Some(ev)) = (&w.analysis, &w.analysis_events) {
        let mut moved = false;
        for razor_analysis::jobs::JobEvent::Changed(j) in ev.try_iter() {
            if w.job_states.get(&j.id) != Some(&j.state) {
                w.job_states.insert(j.id, j.state);
                moved = true;
            }
        }
        if moved {
            a.queue.sync_project(&mut app.cx.project);
        }
    }

    if let Some(rx) = &w.fonts {
        if let Ok(f) = rx.try_recv() {
            app.cx.panels.hooks.fonts = Some(Box::new(f));
            w.fonts = None;
        }
    }
    if let Some(e) = app.cx.panels.hooks.export.as_mut() {
        e.poll();
    }

    // The engine, the AI tools and export see every new revision.
    if app.cx.project.revision != w.rev {
        w.rev = app.cx.project.revision;
        let p = Arc::new(app.cx.project.clone());
        w.rt.set_project(p.clone());
        *w.snapshot.lock() = p.clone();
        w.visuals.sync(&p, &w.cache);
    }
    if w.seq != Some(app.cx.seq) {
        w.seq = Some(app.cx.seq);
        w.rt.set_sequence(app.cx.seq);
    }
}
