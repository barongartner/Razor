//! The shell wired to the real crates: one shared GPU device (razor-gpu, also eframe's), the
//! playback runtime (razor-runtime: razor-engine, razor-media decode, razor-audio output) with
//! razor-render as its compositor, the monitors, clip thumbnails and waveforms, every panel
//! hook, analysis jobs and Ask AI. `install` runs once at startup; `tick` once per UI frame.

pub mod ai;
pub mod gpu;
pub mod grade;
pub mod hooks;
pub mod monitor;
pub mod perf;
pub mod preview_enc;
pub mod previews;
pub mod recover;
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
    /// The shared GPU device (offline renders: compare's before frame).
    pub gpu: Gpu,
    pub visuals: visuals::Visuals,
    pub snapshot: hooks::Snapshot,
    /// The program frame on screen (the monitor sets it; scopes read it).
    pub shown: Arc<Mutex<Option<Presented<GpuFrame>>>>,
    pub analysis: Option<Arc<hooks::Analysis>>,
    analysis_events: Option<crossbeam_channel::Receiver<razor_analysis::jobs::JobEvent>>,
    /// The project's analysis queue being opened on a worker (one queue per cache folder).
    analysis_open: Option<crate::dialogs::jobs::AnalysisOpen>,
    /// Folder of the queue that's open or opening, and the project setting it came from.
    analysis_dir: PathBuf,
    analysis_setting: String,
    ctx: eframe::egui::Context,
    pub ai: Option<Arc<ai::AiShared>>,
    /// razor-ai's tool server (what Claude calls), for the scripted self-test.
    pub tools: Option<Arc<razor_ai::ToolServer>>,
    fonts: Option<Receiver<hooks::Fonts>>,
    rev: u64,
    seq: Option<SequenceId>,
    pub cache: PathBuf,
    /// Media count at the last analysis sync: a re-import of an analysed file reuses its
    /// finished jobs without an event, so new media also triggers a sync.
    synced_media: usize,
    /// Last state seen per analysis job.
    job_states: std::collections::HashMap<razor_analysis::jobs::JobId, razor_analysis::jobs::JobState>,
    /// What the Ask AI editor state was last built from.
    ai_state_key: Option<(SequenceId, razor_core::Time, u64, Vec<razor_core::ItemId>)>,
}

/// What `install` needs from the window, taken on the UI thread.
struct Base {
    rs: eframe::egui_wgpu::RenderState,
    ctx: eframe::egui::Context,
    gpu: Gpu,
}

/// The slow part of `install` (the playback runtime with its decode, render and audio threads,
/// the compositor's pipelines and the scopes'), which needs no UI thread.
struct Heavy {
    rt: Arc<Runtime<GpuFrame>>,
    scopes: hooks::Scopes,
    shown: Arc<Mutex<Option<Presented<GpuFrame>>>>,
    cache: PathBuf,
}

/// `install_later`'s worker, until its result is connected.
pub struct Pending {
    base: Base,
    rx: std::sync::mpsc::Receiver<Heavy>,
}

fn base(app: &mut RazorApp, cc: &eframe::CreationContext<'_>, shared: Option<GpuContext>) -> Option<Base> {
    let Some(rs) = cc.wgpu_render_state.clone() else {
        eprintln!("Razor: no wgpu render state; preview, scopes and export are off");
        return None;
    };
    let ctx = cc.egui_ctx.clone();
    let gpu = match shared {
        Some(c) => {
            app.gpu_watch = Some(c.watch.clone());
            c.gpu
        }
        // eframe made its own device (razor-gpu couldn't open one): share that instead, with
        // Razor's error handler and lost watch on it too.
        None => {
            app.gpu_watch = Some(razor_gpu::health::watch_device(&rs.device, "eframe device"));
            Gpu { device: rs.device.clone(), queue: rs.queue.clone(), adapter_info: Arc::new(rs.adapter.get_info()) }
        }
    };
    Some(Base { rs, ctx, gpu })
}

/// The playback runtime's settings from the environment and Edit > Preferences.
fn runtime_config(app: &RazorApp) -> RuntimeConfig {
    let mut cfg = RuntimeConfig::default();
    if std::env::var_os("RAZOR_MUTE").is_some() {
        cfg.mute = true;
    }
    // How far ahead the mixer renders (A/B measurements; the default rides out a busy CPU).
    if let (Some(a), Some(ms)) = (cfg.audio.as_mut(), std::env::var("RAZOR_AUDIO_AHEAD_MS").ok().and_then(|v| v.parse::<u64>().ok())) {
        a.render_ahead = std::time::Duration::from_millis(ms);
    }
    // Edit > Preferences: the output device and the playback resolution.
    if let Some(a) = cfg.audio.as_mut() {
        let d = app.settings.audio_device.trim();
        a.device = (!d.is_empty()).then(|| d.to_string());
    }
    cfg.engine.playback_scale = app.settings.playback_scale();
    cfg
}

/// Playback: razor-runtime with razor-render as the compositor, and the scopes. Any thread.
fn heavy(base_gpu: &Gpu, rs: &eframe::egui_wgpu::RenderState, ctx: &eframe::egui::Context, cfg: RuntimeConfig, cache: PathBuf) -> Heavy {
    let gpu = base_gpu.clone();
    let _ = std::fs::create_dir_all(&cache);
    // Render previews (Sequence > Render Previews) encode through razor-export on this GPU.
    let encoders: Arc<dyn razor_engine::PreviewEncoderFactory<GpuFrame>> = Arc::new(preview_enc::PreviewEncoders { gpu: gpu.clone() });
    let rt: Arc<Runtime<GpuFrame>> = Arc::new(Runtime::with_previews(cfg, Some(encoders)));
    rt.set_compositor(razor_runtime::GpuCompositor::new(&gpu));
    // Enhance Speech / Isolate Voice audio rendered by razor-enhance plays from here.
    if let Some(a) = rt.program_audio() {
        a.provider().set_ai_audio_cache(&cache);
    }
    let shown = Arc::new(Mutex::new(None));
    let scopes = hooks::Scopes::new(&gpu, rs.clone(), shown.clone(), ctx.clone());
    Heavy { rt, scopes, shown, cache }
}

/// Connect everything now (screenshot runs, which script the first frames). Without a wgpu
/// render state (no GPU at all) the shell keeps its "not connected" placeholders.
pub fn install(app: &mut RazorApp, cc: &eframe::CreationContext<'_>, shared: Option<GpuContext>) {
    let Some(b) = base(app, cc, shared) else { return };
    let h = heavy(&b.gpu, &b.rs, &b.ctx, runtime_config(app), cache_dir(&app.cx.project));
    finish(app, b, h);
}

/// Connect everything once the window is up: the runtime, compositor and scopes are built on a
/// worker while the first frame draws (monitors show "not connected" for that moment), and
/// `poll_pending` connects them on the first frame after.
pub fn install_later(app: &mut RazorApp, cc: &eframe::CreationContext<'_>, shared: Option<GpuContext>) {
    let Some(b) = base(app, cc, shared) else { return };
    let (tx, rx) = std::sync::mpsc::channel();
    let (gpu, rs, ctx, cfg, cache) = (b.gpu.clone(), b.rs.clone(), b.ctx.clone(), runtime_config(app), cache_dir(&app.cx.project));
    let spawned = std::thread::Builder::new().name("razor-wire".into()).spawn(move || {
        let t = std::time::Instant::now();
        let h = heavy(&gpu, &rs, &ctx, cfg, cache);
        crate::desktop::startup::record("wire worker: runtime, compositor, scopes", t.elapsed());
        let _ = tx.send(h);
        ctx.request_repaint();
    });
    match spawned {
        Ok(_) => app.wire_pending = Some(Pending { base: b, rx }),
        Err(_) => {
            let h = heavy(&b.gpu, &b.rs, &b.ctx, runtime_config(app), cache_dir(&app.cx.project));
            finish(app, b, h);
        }
    }
}

/// Connect what `install_later`'s worker built, once it's done and the first frame is shown.
pub fn poll_pending(app: &mut RazorApp, first_frame_shown: bool) {
    let Some(p) = app.wire_pending.as_ref() else { return };
    if !first_frame_shown {
        return;
    }
    match p.rx.try_recv() {
        Ok(h) => {
            let p = app.wire_pending.take().expect("checked above");
            let t = std::time::Instant::now();
            finish(app, p.base, h);
            if crate::profile::enabled() {
                let line = format!(
                    "startup: playback connected {:.0} ms after process start (connecting took {:.1} ms on the UI thread)",
                    crate::desktop::startup::since_start().as_secs_f64() * 1000.0,
                    t.elapsed().as_secs_f64() * 1000.0
                );
                eprintln!("Razor: {line}");
                crate::profile::note(&line);
            }
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => {}
        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
            eprintln!("Razor: the playback runtime didn't start; preview, scopes and export are off");
            app.wire_pending = None;
        }
    }
}

fn finish(app: &mut RazorApp, b: Base, h: Heavy) {
    let Base { rs, ctx, gpu } = b;
    let Heavy { rt, scopes, shown, cache } = h;
    let mut laps = crate::desktop::startup::laps();
    let snapshot: hooks::Snapshot = Arc::new(Mutex::new(Arc::new(app.cx.project.clone())));
    let mut mon = monitor::EngineMonitor::new(rt.clone(), rs.clone(), ctx.clone(), gpu.describe());
    mon.shown_out = Some(shown.clone());
    app.engine = Some(Box::new(mon));
    app.prober = Some(Arc::new(Prober));

    laps.lap("wire: monitor");
    // Thumbnails and waveforms.
    let vis = visuals::Visuals::new(ctx.clone());
    vis.sync(&app.cx.project, &cache);
    app.visuals = Box::new(vis.clone());

    laps.lap("wire: thumbnails and waveforms");
    // Analysis: the project's queue opens on a worker (`tick` installs it); local jobs run here,
    // helper jobs only when the helper answers.
    let analysis_dir = crate::dialogs::jobs::analysis_dir(&app.cx.project);
    let analysis_open = Some(crate::dialogs::jobs::AnalysisOpen::start(analysis_dir.clone(), &ctx));
    app.cx.media.helper.check(Some(&ctx), true);
    let (analysis, analysis_events): (Option<Arc<hooks::Analysis>>, _) = (None, None);

    laps.lap("wire: analysis queue and helper check");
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

    laps.lap("wire: Ask AI tool server");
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
    laps.lap("wire: fonts thread");
    h.scopes = Some(Box::new(scopes));
    h.meters = Some(Box::new(hooks::Meters::new(rt.clone())));
    laps.lap("wire: meters");
    let mut export = hooks::Export::new(&gpu, ctx.clone());
    export.set_ai_audio_cache(cache.clone());
    h.export = Some(Box::new(export));
    h.ai = chat.map(|c| Box::new(c) as Box<dyn crate::panels::hooks::AiChat>);
    laps.lap("wire: export");
    h.previews = Some(Box::new(previews::Previews::new(&gpu, ctx.clone(), cache.clone())));
    laps.lap("wire: previews");
    h.grader = Some(Box::new(grade::Grader::new(&gpu, ctx.clone())));

    laps.lap("wire: grader");
    app.wire = Some(Wire {
        rt,
        gpu: gpu.clone(),
        visuals: vis,
        snapshot,
        shown,
        analysis,
        analysis_events,
        analysis_open,
        analysis_dir,
        analysis_setting: app.cx.project.settings.cache_dir.clone(),
        ctx: ctx.clone(),
        ai: Some(ai_shared),
        tools,
        fonts: Some(frx),
        rev: u64::MAX,
        seq: None,
        cache,
        synced_media: 0,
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
                    let active_before = app.cx.project.active_sequence;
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
                        // The tool that made this edit may read the project right after the
                        // reply (match_color after auto_color measures the new grade): give
                        // it the edited project, not the one from the start of this frame.
                        *w.snapshot.lock() = Arc::new(app.cx.project.clone());
                        // Claude made or switched to another sequence (a copy to cut the reel
                        // in): the timeline follows, or it looks like nothing happened.
                        let now = app.cx.project.active_sequence;
                        if now != active_before {
                            if let Some(seq) = now.filter(|s| *s != app.cx.seq && app.cx.project.sequence(*s).is_some()) {
                                app.cx.commands.push(crate::ctx::Command::ShowSequence { seq, at: None });
                            }
                        }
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
                ai::UiOp::Export { spec, reply } => {
                    let project = app.cx.project.clone();
                    let path = app.cx.project_path.clone();
                    let r = match app.cx.panels.hooks.export.as_mut() {
                        None => Err("export isn't connected in this build".to_string()),
                        Some(q) => ai::export_request(&project, path.as_deref(), q.presets(), &spec).and_then(|(req, warnings)| {
                            let (output, summary) = (req.output.clone(), req.summary.clone());
                            q.add(&project, req).map(|job| razor_ai::QueuedExport { job, output, summary, warnings })
                        }),
                    };
                    if let Ok(q) = &r {
                        app.cx.commands.push(crate::ctx::Command::Status(format!("Ask AI queued {}", q.output.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())));
                    }
                    let _ = reply.send(r);
                }
                ai::UiOp::ExportQueue { reply } => {
                    let r = app.cx.panels.hooks.export.as_deref().map(ai::export_queue_json).ok_or_else(|| "export isn't connected in this build".to_string());
                    let _ = reply.send(r);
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

    // The project's analysis queue: reopen when the project's cache folder changes, install it
    // once it's open.
    // (`analysis_dir` looks at the disk: only when the project's cache setting changed.)
    let setting_changed = app.cx.project.settings.cache_dir != w.analysis_setting;
    let dir = if setting_changed { crate::dialogs::jobs::analysis_dir(&app.cx.project) } else { w.analysis_dir.clone() };
    if setting_changed {
        w.analysis_setting = app.cx.project.settings.cache_dir.clone();
    }
    if dir != w.analysis_dir {
        w.analysis_dir = dir.clone();
        if let Some(old) = w.analysis.take() {
            let _ = std::thread::Builder::new().name("razor-analysis-close".into()).spawn(move || old.queue.shutdown());
        }
        w.analysis_events = None;
        app.cx.media.analysis = None;
        app.cx.panels.hooks.analysis = None;
        app.cx.panels.hooks.transcripts = None;
        w.analysis_open = Some(crate::dialogs::jobs::AnalysisOpen::start(dir, &w.ctx));
    }
    if let Some(r) = w.analysis_open.as_ref().and_then(|o| o.poll()) {
        w.analysis_open = None;
        match r {
            Ok(q) => {
                let ev = q.events();
                let a = Arc::new(hooks::Analysis { queue: Arc::new(q), helper: Default::default(), snapshot: w.snapshot.clone() });
                a.helper.store(app.cx.media.helper.up() == Some(true), Ordering::Relaxed);
                a.queue.sync_project(&mut app.cx.project);
                app.cx.panels.hooks.analysis = Some(Box::new(hooks::AnalysisHook(a.clone())));
                app.cx.panels.hooks.transcripts = Some(Box::new(hooks::Transcripts::new(a.clone(), w.ctx.clone())));
                app.cx.media.analysis = Some(a.clone());
                w.analysis = Some(a);
                w.analysis_events = Some(ev);
                eprintln!("Razor: analysis queue open at {}", w.analysis_dir.display());
            }
            Err(e) => eprintln!("Razor: analysis queue didn't open: {e}"),
        }
    }
    // The revision doesn't move for cache results, so the engines are told below: a proxy that
    // just finished on the helper is what playback should read from now on.
    let mut cache_changed = false;
    let proxies = |p: &Project| p.media.iter().filter(|m| m.proxy.as_ref().is_some_and(|x| x.status == razor_core::JobStatus::Done)).map(|m| m.name.clone()).collect::<Vec<_>>();
    // Analysis results land in the project as cache, not as an edit (undo must not lose them):
    // when a job's state moved (progress events, 4 a second per running job, don't change what
    // lands), after load, undo and redo (any new revision), and when media was added.
    if let (Some(a), Some(ev)) = (&w.analysis, &w.analysis_events) {
        a.helper.store(app.cx.media.helper.up() == Some(true), Ordering::Relaxed);
        let mut moved = false;
        for razor_analysis::jobs::JobEvent::Changed(j) in ev.try_iter() {
            if w.job_states.get(&j.id) != Some(&j.state) {
                w.job_states.insert(j.id, j.state);
                moved = true;
            }
        }
        if moved || app.cx.project.revision != w.rev || app.cx.project.media.len() != w.synced_media {
            w.synced_media = app.cx.project.media.len();
            let before = proxies(&app.cx.project);
            cache_changed = a.queue.sync_project(&mut app.cx.project);
            let after = proxies(&app.cx.project);
            if after != before && !after.is_empty() {
                eprintln!("Razor: proxies ready for {}; playback reads them now", after.join(", "));
            }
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
    if std::mem::take(&mut app.cx.panels.creative.enhance.reset_audio) {
        if let Some(a) = w.rt.program_audio() {
            a.provider().reset_ai_audio();
        }
    }

    // The engine, the AI tools and export see every new revision (and finished analysis).
    if app.cx.project.revision != w.rev || cache_changed {
        w.rev = app.cx.project.revision;
        let p = Arc::new(app.cx.project.clone());
        // The engine keeps render previews under the project's cache folder; when that folder
        // isn't on this PC (F: on another machine) it gets the one Razor uses instead.
        let cache = w.cache.display().to_string();
        if p.settings.cache_dir != cache {
            let mut ep = (*p).clone();
            ep.settings.cache_dir = cache;
            w.rt.set_project(Arc::new(ep));
        } else {
            w.rt.set_project(p.clone());
        }
        *w.snapshot.lock() = p.clone();
        w.visuals.sync(&p, &w.cache);
    }
    if w.seq != Some(app.cx.seq) {
        w.seq = Some(app.cx.seq);
        w.rt.set_sequence(app.cx.seq);
    }
}
