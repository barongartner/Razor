//! Scripted steps for the screenshot mode (`RAZOR_SHOT`), so an end-to-end check needs no
//! person at the keyboard. Each variable adds a step; they run in this order and the
//! screenshot is taken once all of them are done and the program monitor shows the exact
//! frame at the playhead:
//!
//! - `RAZOR_SHOT_IMPORT=<file>|<file>`: import through the normal import path (razor-media
//!   probe, History op) and place the files on V1/A1 at 0.
//! - `RAZOR_SHOT_SOURCE=<secs>`: open the first bin item in the source monitor at that time.
//! - `RAZOR_SHOT_PROXY=off`: play the original files even when proxies are done (the
//!   project's proxy mode), to measure decoding the originals.
//! - `RAZOR_SHOT_WAIT_PROXY=<secs>`: wait (at most that long) until the first bin item's proxy
//!   is done (the import queues it on the render helper), so playback reads the proxy.
//! - `RAZOR_SHOT_SETTLE=<secs>`: wait that long first (thumbnails, waveforms and analysis
//!   started by the import finish), so playback numbers are measured on a quiet PC.
//! - `RAZOR_SHOT_MARKS=1`: source monitor marks: Mark In at 1 s, Mark Out at 2 s, undo both,
//!   redo, then the Clear In / Clear Out / Clear In and Out actions (logs each step and the
//!   undo labels).
//! - `RAZOR_SHOT_SOURCE_PLAY=<secs>`: play the source monitor (its own engine, with sound)
//!   for that long, then stop (logs frames, fps, dropped frames, underruns, who has the sound).
//! - `RAZOR_SHOT_SOURCE_END=1`: play the source clip to its end, wait, press Play again and
//!   check it starts over.
//! - `RAZOR_SHOT_SEEK=<secs>`: move the playhead.
//! - `RAZOR_SHOT_CUT=<secs>`: add an edit (split) at that time on the targeted tracks.
//! - `RAZOR_SHOT_PLAY=<secs>`: play for that long, then stop (logs the frames the engine drew,
//!   fps, dropped frames and audio underruns).
//! - `RAZOR_SHOT_PLAY_END=1`: play the sequence's last second to the end, wait, press Play
//!   again and check it starts over from the beginning.
//! - `RAZOR_SHOT_EXPORT=<out.mp4>`: queue an export through the Export hook
//!   (`RAZOR_SHOT_PRESET`, default `youtube_1080p`) and wait for it.
//! - `RAZOR_SHOT_AI=<secs>`: Ask AI self-test without the claude CLI. Calls razor-ai's tools
//!   through the real tool server and `EditorHost`, in one History transaction like a chat
//!   message: `get_project`, `split` at that time, then `look` there (the JPEG is written next
//!   to the screenshot as `<shot>.look.jpg`).
//! - `RAZOR_SHOT_HOLD=<secs>`: stay open that long before the screenshot (for xdotool).

use crate::app::RazorApp;
use crate::panels::hooks::{ExportRequest, ExportWhere, JobState};
use crate::shell::import::Placement;
use eframe::egui;
use razor_core::{Time, TimeRange};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug)]
enum Step {
    Import(Vec<PathBuf>),
    WaitImport,
    Seek(f64),
    Source(f64),
    SourceSeek(f64),
    ProxyOff,
    WaitProxy(Instant),
    WaitSourceFrame(u32),
    Marks,
    SourcePlay(f64),
    SourcePlaying { until: Instant, start: Time, frames: Vec<Time> },
    /// Play to the end, then Play again. `source`: the source monitor.
    PlayEnd { source: bool },
    WaitStop { source: bool, since: Instant },
    PlayAgain { source: bool, at: Instant },
    Restarted { source: bool, from: Time, at: Instant },
    WaitFrame,
    Cut(f64),
    Play(f64),
    Playing { until: Instant, start: Time, frames: Vec<Time> },
    Export(PathBuf, String),
    WaitExport(u64),
    Hold(f64),
    Holding(Instant),
    Ai(f64),
    AiWait(std::sync::mpsc::Receiver<String>),
}

pub struct Script {
    steps: VecDeque<Step>,
    frame_wait: u32,
    /// Frames spent in the current WaitFrame.
    waited: u32,
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

fn secs(k: &str) -> Option<f64> {
    env(k).and_then(|v| v.parse().ok())
}

impl Script {
    pub fn from_env() -> Option<Script> {
        let mut steps = VecDeque::new();
        if let Some(v) = env("RAZOR_SHOT_IMPORT") {
            steps.push_back(Step::Import(v.split('|').map(PathBuf::from).collect()));
            steps.push_back(Step::WaitImport);
        }
        if env("RAZOR_SHOT_PROXY").is_some_and(|v| v.eq_ignore_ascii_case("off")) {
            steps.push_front(Step::ProxyOff);
        }
        if let Some(t) = secs("RAZOR_SHOT_WAIT_PROXY") {
            steps.push_back(Step::WaitProxy(Instant::now() + Duration::from_secs_f64(t)));
        }
        if let Some(t) = secs("RAZOR_SHOT_SETTLE") {
            steps.push_back(Step::Hold(t));
        }
        if let Some(t) = secs("RAZOR_SHOT_SOURCE") {
            steps.push_back(Step::Source(t));
            steps.push_back(Step::SourceSeek(t));
            steps.push_back(Step::WaitSourceFrame(0));
        }
        if env("RAZOR_SHOT_MARKS").is_some() {
            steps.push_back(Step::Marks);
        }
        if let Some(t) = secs("RAZOR_SHOT_SOURCE_PLAY") {
            steps.push_back(Step::SourcePlay(t));
        }
        if env("RAZOR_SHOT_SOURCE_END").is_some() {
            steps.push_back(Step::PlayEnd { source: true });
        }
        if let Some(t) = secs("RAZOR_SHOT_SEEK") {
            steps.push_back(Step::Seek(t));
        }
        if let Some(t) = secs("RAZOR_SHOT_CUT") {
            steps.push_back(Step::Cut(t));
        }
        if let Some(t) = secs("RAZOR_SHOT_PLAY") {
            steps.push_back(Step::WaitFrame);
            steps.push_back(Step::Play(t));
        }
        if env("RAZOR_SHOT_PLAY_END").is_some() {
            steps.push_back(Step::WaitFrame);
            steps.push_back(Step::PlayEnd { source: false });
        }
        if let Some(t) = secs("RAZOR_SHOT_AI") {
            steps.push_back(Step::Ai(t));
        }
        if let Some(out) = env("RAZOR_SHOT_EXPORT") {
            steps.push_back(Step::Export(PathBuf::from(out), env("RAZOR_SHOT_PRESET").unwrap_or_else(|| "youtube_1080p".into())));
        }
        if let Some(t) = secs("RAZOR_SHOT_HOLD") {
            steps.push_back(Step::Hold(t));
        }
        (!steps.is_empty()).then_some(Script { steps, frame_wait: 0, waited: 0 })
    }
}

/// The program monitor shows the exact frame at the playhead, drawn from the current project.
fn frame_ready(app: &RazorApp) -> bool {
    let Some(w) = &app.wire else { return true };
    w.shown.lock().as_ref().map(|p| p.time == app.cx.playhead && p.revision == app.cx.project.revision).unwrap_or(false)
}

/// Start time of the frame on the source monitor.
fn source_shown(app: &RazorApp) -> Option<Time> {
    app.wire.as_ref().and_then(|w| w.rt.source()).and_then(|e| e.latest()).map(|p| p.time)
}

/// Run the next steps. True once everything is done and the picture is settled.
pub fn tick(app: &mut RazorApp, ctx: &egui::Context) -> bool {
    let Some(mut s) = app.script.take() else { return true };
    let done = run(app, &mut s, ctx);
    app.script = Some(s);
    done
}

fn run(app: &mut RazorApp, s: &mut Script, ctx: &egui::Context) -> bool {
    ctx.request_repaint_after(Duration::from_millis(16));
    loop {
        let Some(step) = s.steps.pop_front() else {
            // Last: the exact frame at the playhead (give up after ~10 s and shoot anyway).
            s.frame_wait += 1;
            return frame_ready(app) || s.frame_wait > 600;
        };
        match step {
            Step::Import(paths) => {
                let seq = app.cx.sequence();
                let place = Placement { video: seq.video_tracks.first().map(|t| t.id), audio: seq.audio_tracks.first().map(|t| t.id), at: Time::ZERO };
                eprintln!("script: importing {} files", paths.len());
                app.import(paths, Some(place), ctx);
            }
            Step::WaitImport => {
                if app.importer.busy() || app.cx.sequence().items().count() == 0 {
                    s.steps.push_front(Step::WaitImport);
                    return false;
                }
                let sq = app.cx.sequence();
                eprintln!("script: imported; {} media, {} items, sequence {:.2} s", app.cx.project.media.len(), sq.items().count(), sq.duration().secs());
                app.timeline.fit();
            }
            Step::Seek(t) => {
                let t = Time::from_secs(t).round_frame(app.cx.rate());
                app.seek(t);
                eprintln!("script: seek {:.3} s", t.secs());
            }
            Step::Source(t) => {
                if let Some(m) = app.cx.project.media.first().map(|m| m.id) {
                    app.cx.commands.push(crate::ctx::Command::OpenSource(m));
                    eprintln!("script: source monitor opens {m} at {t:.3} s");
                }
                // The open runs with this frame's commands; seek on the next.
                return false;
            }
            Step::ProxyOff => {
                // Project settings, not an edit: the engines see it with the next revision.
                app.cx.project.settings.proxy_mode = razor_core::ProxyMode::Off;
                app.cx.project.revision += 1;
                eprintln!("script: proxies off, playback reads the original files");
            }
            Step::WaitProxy(until) => {
                let px = app.cx.project.media.first().and_then(|m| m.proxy.clone());
                let done = px.as_ref().is_some_and(|p| p.status == razor_core::JobStatus::Done);
                if !done && Instant::now() < until {
                    s.steps.push_front(Step::WaitProxy(until));
                    return false;
                }
                eprintln!("script: proxy {:?}", px.map(|p| (p.status, p.width, p.height, p.path)));
            }
            Step::SourceSeek(t) => {
                app.source_seek(Time::from_secs(t));
            }
            Step::WaitSourceFrame(n) => {
                let ready = app.engine.is_some() && source_shown(app) == Some(app.cx.source_time);
                if !ready && n < 600 {
                    s.steps.push_front(Step::WaitSourceFrame(n + 1));
                    return false;
                }
                eprintln!("script: source monitor shows {:?} (wanted {:.3} s)", source_shown(app).map(|t| format!("{:.3} s", t.secs())), app.cx.source_time.secs());
            }
            Step::Marks => {
                use crate::shell::keymap::Action;
                let prev = app.focus;
                app.focus = crate::shell::dock::Focus::Source;
                let show = |app: &RazorApp, what: &str| {
                    let (i, o) = app.cx.source.map(|s| (s.1, s.2)).unwrap_or((None, None));
                    let f = |t: Option<Time>| t.map(|t| format!("{:.3}", t.secs())).unwrap_or_else(|| "-".into());
                    eprintln!("script: marks after {what}: in {} out {} (undo top {:?})", f(i), f(o), app.cx.history.undo_label());
                };
                app.source_seek(Time::from_secs(1.0));
                app.run_action(ctx, Action::MarkIn);
                show(app, "Mark In at 1 s");
                app.source_seek(Time::from_secs(2.0));
                app.run_action(ctx, Action::MarkOut);
                show(app, "Mark Out at 2 s");
                app.undo();
                app.source.sync_source_marks(&mut app.cx);
                show(app, "Undo");
                app.undo();
                app.source.sync_source_marks(&mut app.cx);
                show(app, "Undo");
                app.redo();
                app.redo();
                app.source.sync_source_marks(&mut app.cx);
                show(app, "Redo twice");
                app.run_action(ctx, Action::ClearIn);
                show(app, "Clear In (Ctrl+Shift+I)");
                app.undo();
                app.source.sync_source_marks(&mut app.cx);
                app.run_action(ctx, Action::ClearOut);
                show(app, "Undo, Clear Out (Ctrl+Shift+O)");
                app.undo();
                app.source.sync_source_marks(&mut app.cx);
                app.run_action(ctx, Action::ClearInOut);
                show(app, "Undo, Clear In and Out (Ctrl+Shift+X)");
                app.undo();
                app.source.sync_source_marks(&mut app.cx);
                show(app, "Undo");
                app.focus = prev;
                app.source_seek(Time::from_secs(1.5));
                // Let the engines see the new marks before anything plays.
                return false;
            }
            Step::SourcePlay(t) => {
                let start = app.cx.source_time;
                if let Some(e) = app.engine.as_mut() {
                    e.report(true);
                }
                app.source_play();
                eprintln!("script: source plays from {:.3} s for {t} s", start.secs());
                s.steps.push_front(Step::SourcePlaying { until: Instant::now() + Duration::from_secs_f64(t), start, frames: Vec::new() });
                return false;
            }
            Step::SourcePlaying { until, start, mut frames } => {
                if let Some(p) = source_shown(app) {
                    if frames.last() != Some(&p) {
                        frames.push(p);
                    }
                }
                if Instant::now() < until && app.source.playing {
                    s.steps.push_front(Step::SourcePlaying { until, start, frames });
                    return false;
                }
                let report = app.engine.as_mut().and_then(|e| e.report(true)).unwrap_or_default();
                let ended = !app.source.playing;
                app.source_stop();
                eprintln!(
                    "script: source played {:.3} s -> {:.3} s{}, the monitor showed {} different frames; {report}",
                    start.secs(),
                    app.cx.source_time.secs(),
                    if ended { " (stopped by itself)" } else { "" },
                    frames.len()
                );
            }
            Step::PlayEnd { source } => {
                if source {
                    let len = app.cx.source.and_then(|(m, _, _)| app.cx.project.media(m)).map(|m| m.info.duration).unwrap_or(Time::ZERO);
                    app.source_seek((len - Time::from_secs(1.0)).max(Time::ZERO));
                    app.source_toggle();
                    eprintln!("script: source plays its last second (from {:.3} s of {:.3} s)", app.cx.source_time.secs(), len.secs());
                } else {
                    let end = app.cx.sequence().duration();
                    app.seek((end - Time::from_secs(1.0)).max(Time::ZERO));
                    app.toggle_play();
                    eprintln!("script: program plays its last second (from {:.3} s of {:.3} s)", app.cx.playhead.secs(), end.secs());
                }
                s.steps.push_front(Step::WaitStop { source, since: Instant::now() });
                return false;
            }
            Step::WaitStop { source, since } => {
                let playing = if source { app.source.playing } else { app.cx.playing };
                if playing && since.elapsed() < Duration::from_secs(10) {
                    s.steps.push_front(Step::WaitStop { source, since });
                    return false;
                }
                let at = if source { app.cx.source_time } else { app.cx.playhead };
                eprintln!("script: {} stopped by itself at {:.3} s (still playing: {playing})", if source { "source" } else { "program" }, at.secs());
                s.steps.push_front(Step::PlayAgain { source, at: Instant::now() + Duration::from_millis(500) });
                return false;
            }
            Step::PlayAgain { source, at } => {
                if Instant::now() < at {
                    s.steps.push_front(Step::PlayAgain { source, at });
                    return false;
                }
                // The Play button, exactly as a click runs it.
                let from = if source { app.cx.source_time } else { app.cx.playhead };
                if source {
                    app.source_toggle();
                } else {
                    app.toggle_play();
                }
                s.steps.push_front(Step::Restarted { source, from, at: Instant::now() + Duration::from_secs(1) });
                return false;
            }
            Step::Restarted { source, from, at } => {
                if Instant::now() < at {
                    s.steps.push_front(Step::Restarted { source, from, at });
                    return false;
                }
                let (playing, now) = if source { (app.source.playing, app.cx.source_time) } else { (app.cx.playing, app.cx.playhead) };
                eprintln!(
                    "script: Play again at {:.3} s: {} after 1 s, now at {:.3} s ({})",
                    from.secs(),
                    if playing { "playing" } else { "NOT playing" },
                    now.secs(),
                    if playing && now < from { "started over" } else { "did NOT start over" }
                );
                if source {
                    app.source_stop();
                } else {
                    app.pause();
                }
            }
            Step::WaitFrame => {
                // At most ~10 s: a page without a program monitor never shows one.
                if !frame_ready(app) && s.waited < 600 {
                    s.waited += 1;
                    s.steps.push_front(Step::WaitFrame);
                    return false;
                }
                s.waited = 0;
                eprintln!("script: monitor shows {:.3} s", app.cx.playhead.secs());
            }
            Step::Cut(t) => {
                let t = Time::from_secs(t).round_frame(app.cx.rate());
                app.seek(t);
                let before = app.cx.sequence().items().count();
                crate::timeline::edit::split_at_playhead(&mut app.cx, false);
                eprintln!("script: add edit at {:.3} s: {} -> {} items", t.secs(), before, app.cx.sequence().items().count());
            }
            Step::Play(t) => {
                let start = app.cx.playhead;
                if let Some(e) = app.engine.as_mut() {
                    e.report(false);
                }
                app.play(1.0);
                eprintln!("script: play from {:.3} s for {t} s", start.secs());
                s.steps.push_front(Step::Playing { until: Instant::now() + Duration::from_secs_f64(t), start, frames: Vec::new() });
                return false;
            }
            Step::Playing { until, start, mut frames } => {
                if let Some(p) = app.wire.as_ref().and_then(|w| w.shown.lock().as_ref().map(|p| p.time)) {
                    if frames.last() != Some(&p) {
                        frames.push(p);
                    }
                }
                if Instant::now() < until {
                    s.steps.push_front(Step::Playing { until, start, frames });
                    return false;
                }
                let report = app.engine.as_mut().and_then(|e| e.report(false)).unwrap_or_default();
                app.pause();
                let distinct = frames.len();
                eprintln!(
                    "script: played {:.3} s -> {:.3} s, the monitor showed {distinct} different frames ({}); {report}",
                    start.secs(),
                    app.cx.playhead.secs(),
                    frames.iter().take(12).map(|t| format!("{:.3}", t.secs())).collect::<Vec<_>>().join(" ")
                );
                s.steps.push_front(Step::WaitFrame);
            }
            Step::Export(out, preset) => {
                let seq = app.cx.seq;
                let range = TimeRange::new(Time::ZERO, app.cx.sequence().duration());
                let req = ExportRequest { preset, sequence: seq, range, output: out.clone(), location: ExportWhere::Local };
                let project = app.cx.project.clone();
                match app.cx.panels.hooks.export.as_mut().map(|q| q.add(&project, req)) {
                    Some(Ok(id)) => {
                        eprintln!("script: export {} queued (job {id})", out.display());
                        s.steps.push_front(Step::WaitExport(id));
                    }
                    Some(Err(e)) => eprintln!("script: export refused: {e}"),
                    None => eprintln!("script: no export hook"),
                }
                crate::app::show_export_page(app);
                return false;
            }
            Step::WaitExport(id) => {
                let st = app.cx.panels.hooks.export.as_ref().and_then(|q| q.jobs().iter().find(|j| j.id == id).map(|j| j.state.clone()));
                match st {
                    Some(JobState::Queued) | Some(JobState::Running { .. }) => {
                        s.steps.push_front(Step::WaitExport(id));
                        return false;
                    }
                    other => eprintln!("script: export finished: {other:?}"),
                }
            }
            Step::Ai(t) => {
                let (Some(tools), Some(shared)) = (app.wire.as_ref().and_then(|w| w.tools.clone()), app.wire.as_ref().and_then(|w| w.ai.clone())) else {
                    eprintln!("script: Ask AI isn't connected");
                    continue;
                };
                let look_path = std::env::var("RAZOR_SHOT").map(|p| PathBuf::from(p).with_extension("look.jpg")).ok();
                let (tx, rx) = std::sync::mpsc::channel();
                shared.push(crate::wire::ai::UiOp::Begin(format!("{}: self-test", crate::panels::hooks::AI_UNDO_PREFIX)));
                std::thread::spawn(move || {
                    let mut log = Vec::new();
                    let text = |r: &razor_ai::tools::Reply| r.blocks.iter().filter_map(|b| if let razor_ai::tools::Block::Text(t) = b { Some(t.clone()) } else { None }).collect::<Vec<_>>().join(" ");
                    match tools.call("get_project", serde_json::json!({})) {
                        Ok(r) => log.push(format!("get_project ok ({} chars)", text(&r).len())),
                        Err(e) => log.push(format!("get_project failed: {e}")),
                    }
                    match tools.call("split", serde_json::json!({ "at": t })) {
                        Ok(r) => log.push(format!("split ok: {}", text(&r))),
                        Err(e) => log.push(format!("split failed: {e}")),
                    }
                    shared.push(crate::wire::ai::UiOp::Commit);
                    match tools.call("look", serde_json::json!({ "times": [t], "width": 480 })) {
                        Ok(r) => {
                            for b in &r.blocks {
                                if let razor_ai::tools::Block::Image { mime, data } = b {
                                    log.push(format!("look ok: {mime}, {} bytes", data.len()));
                                    if let Some(p) = &look_path {
                                        let _ = std::fs::write(p, data);
                                    }
                                }
                            }
                        }
                        Err(e) => log.push(format!("look failed: {e}")),
                    }
                    let _ = tx.send(log.join("; "));
                });
                s.steps.push_front(Step::AiWait(rx));
                return false;
            }
            Step::AiWait(rx) => match rx.try_recv() {
                Ok(log) => {
                    eprintln!("script: Ask AI self-test: {log}");
                    eprintln!("script: undo top is {:?}, {} items", app.cx.history.undo_label(), app.cx.sequence().items().count());
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    s.steps.push_front(Step::AiWait(rx));
                    return false;
                }
                Err(e) => eprintln!("script: Ask AI self-test died: {e}"),
            },
            Step::Hold(t) => {
                eprintln!("script: waiting {t} s");
                s.steps.push_front(Step::Holding(Instant::now() + Duration::from_secs_f64(t)));
                return false;
            }
            Step::Holding(until) => {
                if Instant::now() < until {
                    s.steps.push_front(Step::Holding(until));
                    return false;
                }
            }
        }
    }
}
