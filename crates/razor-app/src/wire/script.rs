//! Scripted steps for the screenshot mode (`RAZOR_SHOT`), so an end-to-end check needs no
//! person at the keyboard. Each variable adds a step; they run in this order and the
//! screenshot is taken once all of them are done and the program monitor shows the exact
//! frame at the playhead:
//!
//! - `RAZOR_SHOT_IMPORT=<file>|<file>`: import through the normal import path (razor-media
//!   probe, History op) and place the files on V1/A1 at 0.
//! - `RAZOR_SHOT_SOURCE=<secs>`: open the first bin item in the source monitor at that time.
//! - `RAZOR_SHOT_SEEK=<secs>`: move the playhead.
//! - `RAZOR_SHOT_CUT=<secs>`: add an edit (split) at that time on the targeted tracks.
//! - `RAZOR_SHOT_DO=<action>;<action>`: timeline actions, in order. `fx <registry id> <secs>`
//!   applies an effect, transition or generator the way a drop from the Effects browser does
//!   (effects onto the V1 clip under that time, or A1 for audio; transitions onto the V1 or A1
//!   edit point nearest it; generators onto V1 at it) and selects what it added so the
//!   Inspector shows it. `select <secs>` selects the V1 clip there, `seek <secs>` moves the
//!   playhead.
//! - `RAZOR_SHOT_PLAY=<secs>`: play for that long, then stop (logs the frames the engine drew).
//! - `RAZOR_SHOT_EXPORT=<out.mp4>`: queue an export through the Export hook
//!   (`RAZOR_SHOT_PRESET`, default `youtube_1080p`: a preset id, a preset as JSON, or a .json
//!   file holding one, for custom settings) and wait for it.
//! - `RAZOR_SHOT_AI=<secs>`: Ask AI self-test without the claude CLI. Calls razor-ai's tools
//!   through the real tool server and `EditorHost`, in one History transaction like a chat
//!   message: `get_project`, `split` at that time, then `look` there (the JPEG is written next
//!   to the screenshot as `<shot>.look.jpg`).
//! - Media dialogs: `RAZOR_SHOT_PHONE`, `RAZOR_SHOT_OFFLOAD`, `RAZOR_SHOT_PRPROJ`,
//!   `RAZOR_SHOT_MANAGER`, `RAZOR_SHOT_SEARCH`, `RAZOR_SHOT_JOBS`, `RAZOR_SHOT_DIALOG` (see
//!   `dialogs/shot.rs`).
//! - The creative tools' steps (`RAZOR_SHOT_TEMPLATE`, `_SMART`, `_VOICE`, `_MASK`, `_REFRAME`,
//!   `_ENHANCE`, `_PANEL`, ...): see `creative/shot.rs`.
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
    WaitFrame,
    Cut(f64),
    Do(String),
    Play(f64),
    Playing { until: Instant, start: Time, frames: Vec<Time> },
    Export(PathBuf, String),
    WaitExport(u64),
    Hold(f64),
    Holding(Instant),
    Ai(f64),
    AiWait(std::sync::mpsc::Receiver<String>),
    /// Media dialogs (dialogs/shot.rs).
    Media(crate::dialogs::shot::Step),
    /// Creative tools (templates, smart edits, voiceover, masks, reframe): `creative/shot.rs`.
    Creative(crate::creative_shot::Step),
}

pub struct Script {
    steps: VecDeque<Step>,
    frame_wait: u32,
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
        if let Some(t) = secs("RAZOR_SHOT_SOURCE") {
            steps.push_back(Step::Source(t));
        }
        if let Some(t) = secs("RAZOR_SHOT_SEEK") {
            steps.push_back(Step::Seek(t));
        }
        if let Some(t) = secs("RAZOR_SHOT_CUT") {
            steps.push_back(Step::Cut(t));
        }
        if let Some(v) = env("RAZOR_SHOT_DO") {
            steps.extend(v.split(';').map(|a| a.trim()).filter(|a| !a.is_empty()).map(|a| Step::Do(a.to_string())));
        }
        if let Some(t) = secs("RAZOR_SHOT_PLAY") {
            steps.push_back(Step::WaitFrame);
            steps.push_back(Step::Play(t));
        }
        if let Some(t) = secs("RAZOR_SHOT_AI") {
            steps.push_back(Step::Ai(t));
        }
        if let Some(out) = env("RAZOR_SHOT_EXPORT") {
            steps.push_back(Step::Export(PathBuf::from(out), env("RAZOR_SHOT_PRESET").unwrap_or_else(|| "youtube_1080p".into())));
        }
        steps.extend(crate::dialogs::shot::from_env().into_iter().map(Step::Media));
        steps.extend(crate::creative_shot::steps_from_env().into_iter().map(Step::Creative));
        if let Some(t) = secs("RAZOR_SHOT_HOLD") {
            steps.push_back(Step::Hold(t));
        }
        (!steps.is_empty()).then_some(Script { steps, frame_wait: 0 })
    }
}

/// The program monitor shows the exact frame at the playhead, drawn from the current project.
fn frame_ready(app: &RazorApp) -> bool {
    let Some(w) = &app.wire else { return true };
    w.shown.lock().as_ref().map(|p| p.time == app.cx.playhead && p.revision == app.cx.project.revision).unwrap_or(false)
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
                    app.cx.source_time = Time::from_secs(t);
                    eprintln!("script: source monitor opens {m} at {t:.3} s");
                }
            }
            Step::WaitFrame => {
                if !frame_ready(app) {
                    s.steps.push_front(Step::WaitFrame);
                    return false;
                }
                eprintln!("script: monitor shows {:.3} s", app.cx.playhead.secs());
            }
            Step::Cut(t) => {
                let t = Time::from_secs(t).round_frame(app.cx.rate());
                app.seek(t);
                let before = app.cx.sequence().items().count();
                crate::timeline::edit::split_at_playhead(&mut app.cx, false);
                eprintln!("script: add edit at {:.3} s: {} -> {} items", t.secs(), before, app.cx.sequence().items().count());
            }
            Step::Do(a) => do_action(app, &a),
            Step::Play(t) => {
                let start = app.cx.playhead;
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
                app.pause();
                let distinct = frames.len();
                eprintln!(
                    "script: played {:.3} s -> {:.3} s, the monitor showed {distinct} different frames ({})",
                    start.secs(),
                    app.cx.playhead.secs(),
                    frames.iter().take(12).map(|t| format!("{:.3}", t.secs())).collect::<Vec<_>>().join(" ")
                );
                s.steps.push_front(Step::WaitFrame);
            }
            Step::Export(out, preset) => {
                let seq = app.cx.seq;
                let range = TimeRange::new(Time::ZERO, app.cx.sequence().duration());
                // A preset id, a preset as JSON, or a .json file holding one (custom settings).
                let found = app.cx.panels.hooks.export.as_ref().and_then(|q| q.presets().iter().find(|p| p.id == preset).map(|p| p.preset.clone()));
                let parsed = found.map(Ok).unwrap_or_else(|| {
                    let text = if preset.trim_start().starts_with('{') { Ok(preset.clone()) } else { std::fs::read_to_string(&preset).map_err(|e| format!("preset {preset}: {e}")) };
                    text.and_then(|t| serde_json::from_str::<razor_export::Preset>(&t).map_err(|e| format!("preset {preset}: {e}")))
                });
                let p = match parsed {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("script: {e}");
                        continue;
                    }
                };
                let src = razor_export::SourceFormat::from(&app.cx.sequence().settings);
                let summary = razor_export::custom::summary(&p, &src);
                eprintln!("script: exporting with {summary}");
                let out = razor_export::export::with_extension(&out, &p);
                let req = ExportRequest {
                    preset: p,
                    sequence: seq,
                    range,
                    output: out.clone(),
                    location: ExportWhere::Local,
                    verify: true,
                    captions: Default::default(),
                    summary,
                };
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
            Step::Media(mut st) => {
                if !crate::dialogs::shot::run(app, ctx, &mut st) {
                    s.steps.push_front(Step::Media(st));
                    return false;
                }
            }
            Step::Creative(c) => {
                if let Some(again) = crate::creative_shot::run(app, c, ctx) {
                    s.steps.push_front(Step::Creative(again));
                    return false;
                }
            }
            Step::Hold(t) => {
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

/// One `RAZOR_SHOT_DO` action (see the module docs).
fn do_action(app: &mut RazorApp, action: &str) {
    use crate::panels::DropTarget;
    use razor_core::TrackKind;
    use razor_core::registry::{self, EffectKind};
    let words: Vec<&str> = action.split_whitespace().collect();
    let at = |i: usize| words.get(i).and_then(|w| w.parse::<f64>().ok()).map(|t| Time::from_secs(t).round_frame(app.cx.rate()));
    match words.first().copied() {
        Some("seek") => {
            if let Some(t) = at(1) {
                app.seek(t);
                eprintln!("script: seek {:.3} s", t.secs());
            }
        }
        Some("select") => {
            let Some(t) = at(1) else { return };
            let s = app.cx.sequence();
            let item = s.video_tracks.first().and_then(|tr| tr.item_at(t).map(|i| tr.items[i].id));
            app.cx.selection.items = item.into_iter().collect();
            app.cx.selection.transition = None;
            app.cx.selection.effect = None;
            eprintln!("script: select {item:?}");
        }
        Some("fx") => {
            let (Some(id), Some(t)) = (words.get(1).copied(), at(2)) else {
                eprintln!("script: fx needs an id and a time: {action:?}");
                return;
            };
            let Some(d) = registry::get(id) else {
                eprintln!("script: no registry entry {id}");
                return;
            };
            let s = app.cx.sequence();
            let kind = if matches!(d.kind, EffectKind::Audio | EffectKind::AudioTransition) { TrackKind::Audio } else { TrackKind::Video };
            let Some(track) = s.tracks().find(|tr| tr.kind == kind) else { return };
            let tid = track.id;
            let item = track.item_at(t).map(|i| track.items[i].id);
            let target = match (d.kind, item) {
                (EffectKind::Video | EffectKind::Audio, Some(i)) => DropTarget::Item(i),
                _ => DropTarget::Track { track: tid, at: t },
            };
            let before: Vec<razor_core::TransitionId> = s.tracks().flat_map(|tr| tr.transitions.iter().map(|x| x.id)).collect();
            let ok = crate::panels::drop_effect(&mut app.cx, id, target);
            let s = app.cx.sequence();
            match d.kind {
                EffectKind::Video | EffectKind::Audio => {
                    if let (true, Some(i)) = (ok, item) {
                        let e = s.item(i).and_then(|it| it.effects.iter().rev().find(|e| e.kind == id)).map(|e| e.id);
                        app.cx.selection.items = vec![i];
                        app.cx.selection.transition = None;
                        app.cx.selection.effect = e.map(|e| (i, e));
                    }
                }
                EffectKind::Transition | EffectKind::AudioTransition => {
                    let new = s.tracks().flat_map(|tr| tr.transitions.iter()).find(|x| !before.contains(&x.id) || (x.kind == id && ok));
                    if let Some(x) = new {
                        eprintln!("script: {} at {:.3} s, {:?}, {} frames", x.kind, x.at.secs(), x.align, x.duration.frame_round(app.cx.rate()));
                        app.cx.selection.transition = Some(x.id);
                        app.cx.selection.items.clear();
                        app.cx.selection.effect = None;
                    }
                }
                EffectKind::Generator => {
                    let it = s.video_tracks.iter().flat_map(|tr| tr.items.iter()).find(|it| it.start == t && matches!(&it.kind, razor_core::ItemKind::Generator(g) if g.kind == id)).map(|it| it.id);
                    app.cx.selection.items = it.into_iter().collect();
                    app.cx.selection.transition = None;
                    app.cx.selection.effect = None;
                }
            }
            eprintln!("script: fx {id} at {:.3} s: {}; undo top {:?}", t.secs(), if ok { "applied" } else { "refused" }, app.cx.history.undo_label());
        }
        _ => eprintln!("script: unknown action {action:?}"),
    }
}
