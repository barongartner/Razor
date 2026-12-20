//! Scripted steps for the screenshot mode (`RAZOR_SHOT`), so an end-to-end check needs no
//! person at the keyboard. Each variable adds a step; they run in this order and the
//! screenshot is taken once all of them are done and the program monitor shows the exact
//! frame at the playhead:
//!
//! - `RAZOR_SHOT_IMPORT=<file>|<file>`: import through the normal import path (razor-media
//!   probe, History op) and place the files on V1/A1 at 0. `RAZOR_SHOT_IMPORT_BIN=1` imports into the bin only.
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
//!   (`RAZOR_SHOT_PRESET`, default `youtube_1080p`: a preset id, a preset as JSON, or a .json
//!   file holding one, for custom settings) and wait for it.
//! - `RAZOR_SHOT_AI=<secs>`: Ask AI self-test without the claude CLI. Calls razor-ai's tools
//!   through the real tool server and `EditorHost`, in one History transaction like a chat
//!   message: `get_project`, `split` at that time, then `look` there (the JPEG is written next
//!   to the screenshot as `<shot>.look.jpg`). With `RAZOR_SHOT_AI_COLOR=1` it also calls
//!   `auto_color` on the V1 clip at that time and `match_color` (all) to it, before the split.
//! - Media dialogs: `RAZOR_SHOT_PHONE`, `RAZOR_SHOT_OFFLOAD`, `RAZOR_SHOT_PRPROJ`,
//!   `RAZOR_SHOT_MANAGER`, `RAZOR_SHOT_SEARCH`, `RAZOR_SHOT_JOBS`, `RAZOR_SHOT_DIALOG` (see
//!   `dialogs/shot.rs`).
//! - The creative tools' steps (`RAZOR_SHOT_TEMPLATE`, `_SMART`, `_VOICE`, `_MASK`, `_REFRAME`,
//!   `_ENHANCE`, `_PANEL`, ...): see `creative/shot.rs`.
//! - `RAZOR_SHOT_DO=<step>;<step>;...`: a QA walk, run after the steps above. A step is an
//!   action name from the keymap (`MarkIn`, `Insert`, `Undo`, `PageColor`...) or one of
//!   `seek:<secs>`, `source:<bin index>@<secs>`, `srcseek:<secs>`, `focus:source|timeline`, `select:V1@<secs>`
//!   (`A1`, `V2`..., or `select:none`), `tool:<name>`, `panel:<name>`, `wait:<frames>`,
//!   `play:<secs>`, `ask:<message>` (a real Claude turn through the Ask AI panel, logged to
//!   stderr, waits for it to end), `trim:V1@<secs>:in|out:<frames>:normal|ripple|roll` (ripple takes the
//!   linked partners, captions and markers, as the Ripple tool does), `state:<label>`,
//!   `save:<file>` (File > Save to that path), `drop:<file>|<file>` (a window file drop), `gap:<step>` (version history, workspaces,
//!   compare, auto duck, voiceover recording: see `gaps/script.rs`), `item:<step>` (Rename,
//!   Audio Channels, Normalize, Frame as Image, Preferences, Render Previews, Auto Captions:
//!   see `items/script.rs`),
//!   `menu:<Menu>/<Item>` or `menu:<Menu>/<Sub>/<Item>`
//!   (run a menu item), `fault:<configure|configure-idle|acquire|validation|lost|panic>` (a GPU
//!   failure or a crash on purpose, see `wire/recover.rs`), `seq:<name>` (show a sequence), `fx:<effect id>` (apply to the selection),
//!   `select+:V1@<secs>` (add to the selection), `sleep:<secs>` (wait mid-walk for xdotool)
//!   (prints tracks, marks, playhead and the undo label) and `snap:<name>` (screenshot to
//!   `<shot>.<name>.png` without closing). Steps in fx-ui's word form also work:
//!   `fx <registry id> <secs>` applies an effect, transition or generator the way a drop from
//!   the Effects browser does and selects what it added, `select <secs>` selects the V1 clip
//!   there, `seek <secs>` moves the playhead. Also `fxdrop:<effects browser id>` (drop it on V1 at
//!   the playhead; `razor.shape.rect|ellipse|line` for shapes), `shape:fill=#rrggbb,
//!   stroke=#rrggbb:<px>,radius=<px>,rect=x:y:w:h` (the selected shape's Inspector controls)
//!   and `render:<out.mp4>` (export now, with RAZOR_SHOT_PRESET), `import:<file>` (captions
//!   or a timeline, as File > Import after its dialog) and `export:<srt|vtt|edl|fcpxml|xmeml|
//!   otio>:<file>` (File > Export). Caption lanes: `cue:C1@<secs>`, `cueedit:C1@<secs>[:<text>]`,
//!   `cuecommit`, `cuedrag:C1@<secs>:<+secs>:body|head|tail[:hold]` and `cuedrop`. Clip
//!   keyframes: `key:V1@<secs>:<effect>:<param>:<local secs>:<value>`, `kfshow:V1@<secs>:
//!   <effect>:<param>`, `kfdrag:V1@<secs>:<effect>:<param>:<key secs>:<+secs>[:hold]`, `kfdrop`.
//!   `param:V1@<secs>:<effect>:<param>:<value>` sets an effect value (number, true/false or a
//!   choice) as one undo step.
//! - `RAZOR_SHOT_HOLD=<secs>`: stay open that long before the screenshot (for xdotool).
//! - `RAZOR_SHOT_TRACE=1`: print the state (as `state:` does) whenever the project changes, so
//!   mouse edits made with xdotool during a hold show up in the log.
//! - `RAZOR_SHOT_PERF=<folder of clips>`: the UI benchmark (`perf.rs`): a 200 item, 10 track
//!   timeline from those clips, then zoom, pan, scrub and play with p50/p95/max frame times.

use crate::app::RazorApp;
use crate::panels::hooks::{ExportRequest, ExportWhere, JobState};
use crate::shell::import::Placement;
use eframe::egui;
use razor_core::{Time, TimeRange};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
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
    /// `ask:` queued; wait until the panel has sent it and Claude's turn is over. Gives up at `until`.
    AskWait { until: Instant },
    /// Media dialogs (dialogs/shot.rs).
    Media(crate::dialogs::shot::Step),
    /// Creative tools (templates, smart edits, voiceover, masks, reframe): `creative/shot.rs`.
    Creative(crate::creative_shot::Step),
    Do(String),
    Wait(u32),
    Snap(PathBuf),
    SnapWait(Arc<Mutex<bool>>),
    Perf(Box<super::perf::Bench>),
}

pub struct Script {
    steps: VecDeque<Step>,
    frame_wait: u32,
    trace: Option<u64>,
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
        steps.extend(crate::dialogs::shot::from_env().into_iter().map(Step::Media));
        steps.extend(crate::creative_shot::steps_from_env().into_iter().map(Step::Creative));
        if let Some(v) = env("RAZOR_SHOT_DO") {
            for d in v.split(';').map(str::trim).filter(|d| !d.is_empty()) {
                steps.push_back(Step::Do(d.to_string()));
            }
        }
        if let Some(dir) = env("RAZOR_SHOT_PERF") {
            steps.push_back(Step::Perf(Box::new(super::perf::Bench::new(PathBuf::from(dir)))));
        }
        if let Some(t) = secs("RAZOR_SHOT_HOLD") {
            steps.push_back(Step::Hold(t));
        }
        (!steps.is_empty()).then_some(Script { steps, frame_wait: 0, trace: env("RAZOR_SHOT_TRACE").map(|_| 0) })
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
    let Some(mut s) = app.script.take() else {
        // A plain RAZOR_SHOT (no steps): wait for the program monitor's first frame, at most
        // ~10 s, so a big project isn't shot before it has a picture.
        app.shot_wait += 1;
        if !frame_ready(app) && app.shot_wait < 600 {
            ctx.request_repaint_after(Duration::from_millis(16));
            return false;
        }
        return true;
    };
    let done = run(app, &mut s, ctx);
    app.script = Some(s);
    done
}

fn run(app: &mut RazorApp, s: &mut Script, ctx: &egui::Context) -> bool {
    ctx.request_repaint_after(Duration::from_millis(16));
    if let Some(rev) = &mut s.trace {
        if *rev != app.cx.project.revision && !app.cx.history.in_transaction() {
            *rev = app.cx.project.revision;
            dump_state(app, &format!("trace rev {rev}"));
        }
    }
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
                // RAZOR_SHOT_IMPORT_BIN=1: into the bin only, like File > Import, to cut from there.
                let bin_only = env("RAZOR_SHOT_IMPORT_BIN").is_some();
                eprintln!("script: importing {} files{}", paths.len(), if bin_only { " into the bin" } else { "" });
                app.import(paths, (!bin_only).then_some(place), ctx);
            }
            Step::WaitImport => {
                if app.importer.busy() || (app.cx.sequence().items().count() == 0 && (env("RAZOR_SHOT_IMPORT_BIN").is_none() || app.cx.project.media.is_empty())) {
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
                app.sync_source_marks();
                show(app, "Undo");
                app.undo();
                app.sync_source_marks();
                show(app, "Undo");
                app.redo();
                app.redo();
                app.sync_source_marks();
                show(app, "Redo twice");
                app.run_action(ctx, Action::ClearIn);
                show(app, "Clear In (Ctrl+Shift+I)");
                app.undo();
                app.sync_source_marks();
                app.run_action(ctx, Action::ClearOut);
                show(app, "Undo, Clear Out (Ctrl+Shift+O)");
                app.undo();
                app.sync_source_marks();
                app.run_action(ctx, Action::ClearInOut);
                show(app, "Undo, Clear In and Out (Ctrl+Shift+X)");
                app.undo();
                app.sync_source_marks();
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
                app.source_play(1.0);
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
                // Give up after ~5 s (the end of the sequence has no frame to show).
                s.frame_wait += 1;
                if !frame_ready(app) && s.frame_wait < 300 {
                    s.steps.push_front(Step::WaitFrame);
                    return false;
                }
                s.frame_wait = 0;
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
                let color_clip = std::env::var("RAZOR_SHOT_AI_COLOR").ok().filter(|v| v == "1").and_then(|_| {
                    let s = app.cx.sequence();
                    let tt = Time::from_secs(t);
                    s.video_tracks.first().and_then(|tr| tr.item_at(tt).map(|i| tr.items[i].id.to_string()))
                });
                let (tx, rx) = std::sync::mpsc::channel();
                shared.push(crate::wire::ai::UiOp::Begin(format!("{}: self-test", crate::panels::hooks::AI_UNDO_PREFIX)));
                std::thread::spawn(move || {
                    let mut log = Vec::new();
                    let text = |r: &razor_ai::tools::Reply| r.blocks.iter().filter_map(|b| if let razor_ai::tools::Block::Text(t) = b { Some(t.clone()) } else { None }).collect::<Vec<_>>().join(" ");
                    match tools.call("get_project", serde_json::json!({})) {
                        Ok(r) => log.push(format!("get_project ok ({} chars)", text(&r).len())),
                        Err(e) => log.push(format!("get_project failed: {e}")),
                    }
                    if let Some(c) = &color_clip {
                        match tools.call("auto_color", serde_json::json!({ "items": [c], "at": t })) {
                            Ok(r) => log.push(format!("auto_color ok: {}", text(&r))),
                            Err(e) => log.push(format!("auto_color failed: {e}")),
                        }
                        match tools.call("match_color", serde_json::json!({ "reference": c, "all": true })) {
                            Ok(r) => log.push(format!("match_color ok: {}", text(&r))),
                            Err(e) => log.push(format!("match_color failed: {e}")),
                        }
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
            Step::AskWait { until } => {
                let running = app.cx.panels.hooks.ai.as_ref().map(|ai| ai.running()).unwrap_or(false);
                let pending = app.cx.script_ask.is_some();
                if Instant::now() > until {
                    eprintln!("
script: ask: gave up waiting for Claude");
                } else if pending || running {
                    // The panel sends it on its next frame and `running` holds until the turn ends.
                    ctx.request_repaint_after(Duration::from_millis(100));
                    s.steps.push_front(Step::AskWait { until });
                    return false;
                } else {
                    eprintln!("
script: ask: turn over; undo top {:?}, {} items, {:.2}s long", app.cx.history.undo_label(), app.cx.sequence().items().count(), app.cx.sequence().duration().secs());
                }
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
            Step::Do(d) => {
                eprintln!("script: do {d}");
                if let Some(next) = run_do(app, &d, ctx) {
                    s.steps.push_front(next);
                    return false;
                }
            }
            Step::Wait(n) => {
                if n > 0 {
                    s.steps.push_front(Step::Wait(n - 1));
                    return false;
                }
            }
            Step::Snap(path) => {
                let done = Arc::new(Mutex::new(false));
                let (d2, c2) = (done.clone(), ctx.clone());
                ctx.request_screenshot(move |img| {
                    match crate::shell::shot::save_png(&img, &path) {
                        Ok(()) => eprintln!("script: snap {}", path.display()),
                        Err(e) => eprintln!("script: snap failed: {e}"),
                    }
                    *d2.lock().unwrap() = true;
                    c2.request_repaint();
                });
                s.steps.push_front(Step::SnapWait(done));
                return false;
            }
            Step::SnapWait(done) => {
                if !*done.lock().unwrap() {
                    s.steps.push_front(Step::SnapWait(done));
                    return false;
                }
            }
            Step::Perf(mut b) => {
                if !b.tick(app, ctx) {
                    s.steps.push_front(Step::Perf(b));
                    return false;
                }
            }
            Step::Hold(t) => {
                eprintln!("script: waiting {t} s");
                s.steps.push_front(Step::Holding(Instant::now() + Duration::from_secs_f64(t)));
                return false;
            }
            Step::Holding(until) => {
                let now = Instant::now();
                if now < until {
                    // An idle window draws no frames on its own: wake it when the wait is over
                    // (and now and then, so the log keeps up), or the walk stalls here.
                    ctx.request_repaint_after((until - now).min(Duration::from_millis(250)));
                    s.steps.push_front(Step::Holding(until));
                    return false;
                }
            }
        }
    }
}

/// `V1@2.5` -> the item on that track under that time.
fn item_at(app: &RazorApp, spec: &str) -> Option<razor_core::ItemId> {
    let (track, t) = spec.split_once('@')?;
    let t = Time::from_secs(t.parse().ok()?);
    let n: usize = track.get(1..)?.parse().ok()?;
    let seq = app.cx.sequence();
    let tracks = if track.starts_with('V') { &seq.video_tracks } else { &seq.audio_tracks };
    let tr = tracks.get(n.checked_sub(1)?)?;
    tr.item_at(t).map(|i| tr.items[i].id)
}

/// Prints the sequence as the QA log reads it.
pub fn dump_state(app: &RazorApp, label: &str) {
    let seq = app.cx.sequence();
    let f = |t: Time| format!("{:.3}", t.secs());
    let mut out = format!(
        "state {label}: playhead {} playing {} loop {} in {:?} out {:?} undo {:?} redo {:?} tool {:?} page {:?} sel {}",
        f(app.cx.playhead),
        app.cx.playing,
        app.cx.loop_playback,
        seq.mark_in.map(f),
        seq.mark_out.map(f),
        app.cx.history.undo_label(),
        app.cx.history.redo_label(),
        app.timeline.tool,
        app.page,
        app.cx.selection.items.len()
    );
    if let Some(m) = app.cx.panels.hooks.meters.as_ref() {
        let l = m.loudness();
        out += &format!("\n  meters master {:?} momentary {:?} true peak {:?}", m.master().map(|m| m.peak_db), l.as_ref().map(|l| l.momentary), l.as_ref().map(|l| l.true_peak));
    }
    if let Some((m, i, o)) = app.cx.source {
        let r = app.source_rate();
        // Whole frames show as "frame N"; anything between frames shows its remainder.
        let fr = |t: Time| if t.floor_frame(r) == t { format!("frame {}", t.frame(r)) } else { format!("between frames ({} flicks past {})", (t - t.floor_frame(r)).0, t.frame(r)) };
        out += &format!("\n  source {m} at {} ({}) in {:?} out {:?} playing {}", f(app.cx.source_time), fr(app.cx.source_time), i.map(fr), o.map(fr), app.source.playing);
    }
    // Audio roles (tagging), for the media that has sound.
    let roles: Vec<String> = app.cx.project.media.iter().filter(|m| !m.info.audio.is_empty()).map(|m| format!("{} {}", m.name, m.audio_role.as_ref().map(|r| format!("{:?}", r.role)).unwrap_or_else(|| "untagged".into()))).collect();
    if !roles.is_empty() {
        out += &format!("\n  roles: {}", roles.join(", "));
    }
    for (k, tracks) in [("V", &seq.video_tracks), ("A", &seq.audio_tracks)] {
        for (n, tr) in tracks.iter().enumerate() {
            let items: Vec<String> = tr
                .items
                .iter()
                .map(|it| {
                    let sel = if app.cx.selection.items.contains(&it.id) { "*" } else { "" };
                    let extra = match &it.kind {
                        razor_core::ItemKind::Nested { .. } => " nested".to_string(),
                        razor_core::ItemKind::Adjustment => format!(" adjustment fx {}", it.effects.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>().join(",")),
                        _ => String::new(),
                    };
                    let speed = it.speed().filter(|s| s.rate != 1.0).map(|s| format!(" speed {}", s.rate)).unwrap_or_default();
                    let group = it.group.map(|g| format!(" group {g}")).unwrap_or_default();
                    format!("{sel}[{} {}..{} src {:?}{}{extra}{speed}{group}]", it.name, f(it.start), f(it.end()), it.source_in().map(f), if it.enabled { "" } else { " off" })
                })
                .collect();
            let tx = if tr.transitions.is_empty() { String::new() } else { format!(" +{} transitions", tr.transitions.len()) };
            out += &format!("\n  {k}{}{}: {}{tx}", n + 1, if tr.muted { " muted" } else { "" }, items.join(" "));
            for it in &tr.items {
                for e in &it.effects {
                    for (name, p) in e.params.iter().filter(|(_, p)| p.animated()) {
                        let keys: Vec<String> = p.keys.iter().map(|k| format!("{}={:?}", f(k.t), k.v)).collect();
                        out += &format!("\n    keys {} {}.{name}: {}", it.name, e.kind, keys.join(" "));
                    }
                }
            }
        }
    }
    for (n, c) in seq.captions.iter().enumerate() {
        let cues: Vec<String> = c
            .cues
            .iter()
            .map(|q| {
                let sel = if app.cx.selection.cue.map(|x| x.1) == Some(q.id) { "*" } else { "" };
                format!("{sel}[{:?} {}..{}]", q.text, f(q.start), f(q.end))
            })
            .collect();
        out += &format!("\n  C{}{} {:?}: {}", n + 1, if c.enabled { "" } else { " hidden" }, c.name, cues.join(" "));
    }
    out += &format!("\n  sequence {:?} ({} in project), {} caption tracks", seq.name, app.cx.project.sequences.len(), seq.captions.len());
    if !seq.markers.is_empty() {
        out += &format!("\n  markers: {}", seq.markers.iter().map(|m| f(m.time)).collect::<Vec<_>>().join(" "));
    }
    let p = &app.cx.project;
    let name = |s: &razor_core::SequenceId| p.sequence(*s).map(|x| x.name.clone()).unwrap_or_else(|| format!("{s}?"));
    out += &format!(
        "\n  sequence {} | tabs [{}] | bin sequences [{}] | bin adjustment layers [{}] | pps {:.1} scroll {:.2}",
        seq.name,
        app.timeline.tabs.open.iter().map(name).collect::<Vec<_>>().join(", "),
        p.sequences.iter().map(|s| s.name.clone()).collect::<Vec<_>>().join(", "),
        p.adjustment_layers.iter().map(|a| a.name.clone()).collect::<Vec<_>>().join(", "),
        app.timeline.pps,
        app.timeline.scroll
    );
    eprintln!("script: {out}");
}

/// One `RAZOR_SHOT_DO` step. Returns a step to run next when this one has to wait.
fn run_do(app: &mut RazorApp, d: &str, ctx: &egui::Context) -> Option<Step> {
    // fx-ui's word form (`fx razor.blur.gaussian 2.5`) has spaces and no colon.
    if !d.contains(':') && d.contains(' ') {
        do_words(app, d);
        return None;
    }
    let (verb, arg) = d.split_once(':').unwrap_or((d, ""));
    let rate = app.cx.rate();
    match verb {
        "seek" => app.seek(Time::from_secs(arg.parse().unwrap_or(0.0)).round_frame(rate)),
        "source" => {
            let (i, t) = arg.split_once('@').unwrap_or((arg, "0"));
            let m = app.cx.project.media.get(i.parse::<usize>().unwrap_or(0)).map(|m| m.id);
            if let Some(m) = m {
                app.cx.commands.push(crate::ctx::Command::OpenSource(m));
                app.focus = crate::shell::dock::Focus::Source;
                // On the Cut page a pick in the media strip also puts the viewer on the source.
                if app.page == crate::shell::pages::Page::Cut {
                    app.cut.mode = crate::cut::ViewMode::Source;
                }
                let t = t.to_string();
                return Some(Step::Do(format!("srcseek:{t}")));
            }
            eprintln!("script: no media {i}");
        }
        "srcseek" => app.source_seek(Time::from_secs(arg.parse().unwrap_or(0.0)).round_frame(rate)),
        "focus" => {
            app.focus = if arg == "source" { crate::shell::dock::Focus::Source } else { crate::shell::dock::Focus::Timeline };
        }
        "select" => {
            app.cx.selection.items.clear();
            if arg != "none" {
                match item_at(app, arg) {
                    Some(i) => app.cx.selection.items = if app.timeline.linked_selection { app.cx.project.expand_linked(app.cx.seq, &[i]) } else { vec![i] },
                    None => eprintln!("script: nothing at {arg}"),
                }
            }
        }
        // `select+:V1@12`: add a clip (and its linked clips) to the selection.
        "select+" => match item_at(app, arg) {
            Some(i) => {
                for x in app.cx.project.expand_linked(app.cx.seq, &[i]) {
                    if !app.cx.selection.items.contains(&x) {
                        app.cx.selection.items.push(x);
                    }
                }
            }
            None => eprintln!("script: nothing at {arg}"),
        },
        "tool" => match crate::timeline::Tool::ALL.iter().copied().find(|x| format!("{x:?}").eq_ignore_ascii_case(arg)) {
            Some(t) => app.timeline.tool = t,
            None => eprintln!("script: no tool {arg}"),
        },
        "panel" => app.show_panel(arg),
        // `ask:<message>`: send it in the Ask AI panel as if typed (a real Claude turn on the
        // claude CLI login), print the turn to stderr, and wait up to 10 minutes for it to end.
        "ask" => {
            if app.cx.panels.hooks.ai.is_none() {
                eprintln!("script: ask: Claude isn't connected in this run");
                return None;
            }
            app.cx.script_log_ai = true;
            app.cx.script_ask = Some(arg.to_string());
            app.show_panel("Ask AI");
            eprintln!("
script: ask: {arg}");
            return Some(Step::AskWait { until: Instant::now() + Duration::from_secs(600) });
        }
        "wait" => return Some(Step::Wait(arg.parse().unwrap_or(1))),
        // `sleep:<secs>`: stay open mid-walk (xdotool drives the window meanwhile).
        "sleep" => return Some(Step::Hold(arg.parse().unwrap_or(1.0))),
        "play" => {
            return Some(Step::Play(arg.parse().unwrap_or(1.0)));
        }
        "trim" => {
            let parts: Vec<&str> = arg.split(':').collect();
            let (Some(spec), Some(edge), Some(n), Some(mode)) = (parts.first(), parts.get(1), parts.get(2).and_then(|n| n.parse::<i64>().ok()), parts.get(3)) else {
                eprintln!("script: bad trim {arg}");
                return None;
            };
            let edge = if *edge == "in" { razor_core::ops::Edge::Head } else { razor_core::ops::Edge::Tail };
            let mode = match *mode {
                "ripple" => razor_core::ops::TrimMode::Ripple,
                "roll" => razor_core::ops::TrimMode::Roll,
                _ => razor_core::ops::TrimMode::Normal,
            };
            match item_at(app, spec) {
                // Ripple goes the way the Ripple tool's drag does: the clip and its linked
                // partners, with captions and markers.
                Some(i) if mode == razor_core::ops::TrimMode::Ripple => {
                    let seq = app.cx.seq;
                    let mut items = vec![i];
                    items.extend(app.cx.project.expand_linked(seq, &[i]).into_iter().filter(|x| *x != i));
                    let r = app.cx.edit("Ripple Edit", |p| p.ripple_trim_linked(seq, &items, edge, Time::from_frames(n, rate)));
                    eprintln!("script: ripple trim {} items -> {r:?}", items.len());
                }
                Some(i) => {
                    let r = crate::timeline::edit::trim(&mut app.cx, i, edge, Time::from_frames(n, rate), mode);
                    eprintln!("script: trim -> {r:?}");
                }
                None => eprintln!("script: nothing at {spec}"),
            }
        }
        "state" => dump_state(app, arg),
        // `smart:beat` (or any RAZOR_SHOT_SMART op) opens Smart Edits on it and applies its
        // preview, mid-walk; `smart:beat:picture` ticks Picture only first.
        "smart" => {
            let (key, opt) = arg.split_once(':').unwrap_or((arg, ""));
            if let Some(op) = crate::creative_shot::op_from_key(key) {
                app.cx.panels.creative.smart.open(op);
                app.cx.panels.creative.smart.params.beat_picture_only = opt == "picture";
                app.show_panel(crate::creative::SMART);
                return Some(Step::Creative(crate::creative_shot::Step::SmartApply(Instant::now())));
            }
            eprintln!("script: no smart edit called {key}");
        }
        "gap" => {
            if let Some(again) = crate::gaps::script::run(app, arg, ctx) {
                return Some(Step::Do(again));
            }
        }
        // `item:<step>`: the menu items in `crate::items` (see `items/script.rs`).
        "item" => {
            if let Some(again) = crate::items::script::run(app, arg, ctx) {
                return Some(Step::Do(again));
            }
        }
        // `menu:Clip/Video Options/Add Frame Hold`: run a menu item by its labels, the way a
        // click on it does (disabled items are reported, not run).
        "menu" => {
            let path: Vec<&str> = arg.split('/').collect();
            let st = crate::shell::menus::MenuState {
                recent: &[],
                panels: &[],
                page: app.page,
                snapping: app.timeline.snapping,
                linked: app.timeline.linked_selection,
                waveforms: app.timeline.show_waveforms,
                thumbnails: app.timeline.show_thumbnails,
                safe_margins: false,
                loop_playback: app.cx.loop_playback,
                fullscreen: false,
                frame_times: false,
                second_window: false,
                workspaces: &[],
                workspace: "",
            };
            let mut nodes = crate::shell::menus::build(path[0], &app.cx, &app.keymap, &st);
            let mut found = None;
            for (k, part) in path.iter().enumerate().skip(1) {
                let last = k == path.len() - 1;
                let hit = nodes.into_iter().find(|n| match n {
                    crate::shell::menus::Node::Item(i) => last && i.label == *part,
                    crate::shell::menus::Node::Sub { label, .. } => !last && label == part,
                    _ => false,
                });
                match hit {
                    Some(crate::shell::menus::Node::Sub { kids, .. }) => nodes = kids,
                    Some(crate::shell::menus::Node::Item(i)) => {
                        found = Some(i);
                        break;
                    }
                    _ => break,
                }
            }
            match found {
                Some(crate::shell::menus::Item { cmd: Some(c), .. }) => app.menu_cmd(ctx, c),
                Some(_) => eprintln!("script: menu {arg} is disabled"),
                None => eprintln!("script: no menu item {arg}"),
            }
        }
        // `seq:<name>`: show that sequence, as clicking its tab does.
        "seq" => match app.cx.project.sequences.iter().find(|s| s.name == arg).map(|s| s.id) {
            Some(s) => app.show_sequence(s, None),
            None => eprintln!("script: no sequence {arg}"),
        },
        // `fx:<registry id>`: apply an effect to the selection (double-click in Effects).
        "fx" => match razor_core::registry::get(arg) {
            Some(d) => {
                let (seq, sel) = (app.cx.seq, app.cx.selection.items.clone());
                let kind = d.id;
                app.cx.edit("Apply Effect", |p| {
                    for i in &sel {
                        p.add_effect(seq, *i, kind, None)?;
                    }
                    Ok(())
                });
            }
            None => eprintln!("script: no effect {arg}"),
        },
        // `import:<file>`: captions (.srt, .vtt) or a timeline (.edl, .fcpxml, .xml, .otio),
        // the same as File > Import after the file dialog.
        // `drop:<file>|<file>`: files dropped on the window away from the timeline, through
        // the same path as a real drop (so into the bin).
        "drop" => {
            let files: Vec<PathBuf> = arg.split('|').map(PathBuf::from).collect();
            eprintln!("script: drop {} files on the window", files.len());
            app.drop_files(files, None, ctx);
        }
        "import" | "export" => {
            use crate::shell::interchange::{self as ix, CaptionFormat, Xfer};
            let (x, path) = if verb == "import" {
                let caps = arg.to_ascii_lowercase().ends_with(".srt") || arg.to_ascii_lowercase().ends_with(".vtt");
                (if caps { Xfer::ImportCaptions } else { Xfer::ImportTimeline }, arg)
            } else {
                // `export:<srt|vtt|edl|fcpxml|xmeml|otio>:<file>`
                let (f, path) = arg.split_once(':').unwrap_or((arg, ""));
                let x = match f {
                    "srt" => Xfer::ExportCaptions(CaptionFormat::Srt),
                    "vtt" => Xfer::ExportCaptions(CaptionFormat::Vtt),
                    "edl" => Xfer::ExportTimeline(razor_interchange::Format::Edl),
                    "fcpxml" => Xfer::ExportTimeline(razor_interchange::Format::Fcpxml),
                    "xmeml" => Xfer::ExportTimeline(razor_interchange::Format::Xmeml),
                    _ => Xfer::ExportTimeline(razor_interchange::Format::Otio),
                };
                (x, path)
            };
            let t = ix::run(&mut app.cx, x, std::path::Path::new(path), app.prober.as_ref());
            eprintln!("script: {} -> {}{}", verb, t.summary(), t.lines.iter().skip(1).map(|l| format!("\n    {l}")).collect::<String>());
            app.interchange.show(&mut app.cx, t);
            app.timeline.fit();
        }
        // `render:<out.mp4>`: RAZOR_SHOT_EXPORT at this point of the walk (after edits made
        // by the steps before it). Preset from RAZOR_SHOT_PRESET.
        // Caption lanes: `cue:C1@<secs>` selects the cue there, `cueedit:C1@<secs>[:<text>]`
        // opens its inline editor (and types), `cuecommit` presses Enter,
        // `cuedrag:C1@<secs>:<+secs>:body|head|tail[:hold]` drags it, `cuedrop` lets go.
        "cue" | "cueedit" | "cuedrag" => {
            let mut parts = arg.splitn(2, ':');
            let spec = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            let (lane, t) = spec.split_once('@').unwrap_or((spec, "0"));
            let n: usize = lane.trim_start_matches('C').parse().unwrap_or(1);
            let t = Time::from_secs(t.parse().unwrap_or(0.0));
            let Some((track, cue)) = app.timeline.script_cue_at(&app.cx, n, t) else {
                eprintln!("script: no cue on {lane} at {:.3}", t.secs());
                return Some(Step::Wait(2));
            };
            match verb {
                "cue" => app.timeline.select_cue(&mut app.cx, track, Some(cue)),
                "cueedit" => {
                    app.timeline.start_cue_edit(&mut app.cx, track, cue);
                    if !rest.is_empty() {
                        app.timeline.set_cue_edit_text(rest);
                    }
                }
                _ => {
                    let f: Vec<&str> = rest.split(':').collect();
                    let dt = Time::from_secs(f.first().and_then(|v| v.parse().ok()).unwrap_or(0.0));
                    let zone = match f.get(1).copied() {
                        Some("head") => crate::timeline::captions::CueZone::Head,
                        Some("tail") => crate::timeline::captions::CueZone::Tail,
                        _ => crate::timeline::captions::CueZone::Body,
                    };
                    let hold = f.get(2) == Some(&"hold");
                    app.timeline.script_cue_drag(&mut app.cx, track, cue, zone, dt, !hold);
                }
            }
        }
        // Keyframes on clips: `key:V1@<secs>:<effect kind>:<param>:<local secs>:<value>` sets a
        // float keyframe (what the Inspector's diamond button does), `kfshow:V1@<secs>:<effect
        // kind>:<param>` picks the parameter the clip shows (its menu's Show Keyframes),
        // `kfdrag:V1@<secs>:<effect kind>:<param>:<key local secs>:<+secs>[:hold]` drags a
        // diamond and `kfdrop` lets go.
        "key" | "kfshow" | "kfdrag" | "param" => {
            let f: Vec<&str> = arg.split(':').collect();
            let (Some(spec), Some(kind), Some(param)) = (f.first(), f.get(1), f.get(2)) else {
                eprintln!("script: bad {verb} {arg}");
                return Some(Step::Wait(2));
            };
            let Some(item) = item_at(app, spec) else {
                eprintln!("script: nothing at {spec}");
                return Some(Step::Wait(2));
            };
            let Some(effect) = app.cx.sequence().item(item).and_then(|i| i.effects.iter().find(|e| e.kind == *kind).map(|e| e.id)) else {
                eprintln!("script: no {kind} on {spec}");
                return Some(Step::Wait(2));
            };
            let num = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
            let seq = app.cx.seq;
            match verb {
                "key" => {
                    let (t, v) = (Time::from_secs(num(3)), num(4));
                    app.cx.edit("Add Keyframe", |p| p.set_keyframe(seq, item, effect, param, t, razor_core::Value::Float(v), razor_core::Interp::Linear));
                }
                "param" => {
                    // param:V1@secs:<effect>:<param>:<value> sets a value the way the Inspector does.
                    let raw = f.get(3).copied().unwrap_or("");
                    let v = match (raw.parse::<f64>(), raw) {
                        (Ok(x), _) => razor_core::Value::Float(x),
                        (_, "true" | "false") => razor_core::Value::Bool(raw == "true"),
                        _ => razor_core::Value::Choice(raw.to_string()),
                    };
                    let label = format!("Change {param}");
                    let ok = app.cx.edit(&label, |p| p.set_param(seq, item, effect, param, v.clone(), None)).is_some();
                    eprintln!("script: {param} = {raw} on {spec}: {ok}");
                }
                "kfshow" => app.timeline.show_keys(item, effect, param),
                _ => {
                    let k = crate::timeline::keys::KeyRef { item, effect, param: param.to_string(), t: Time::from_secs(num(3)).round_frame(rate) };
                    app.timeline.script_key_drag(&mut app.cx, k, Time::from_secs(num(4)), f.get(5) != Some(&"hold"));
                }
            }
        }
        "kfdrop" => app.timeline.finish_key_drag(&mut app.cx),
        "cuecommit" => app.timeline.commit_cue_edit(&mut app.cx),
        "cuedrop" => app.timeline.script_cue_drop(&mut app.cx),
        "fxsearch" => app.cx.panels.effects_search = Some(arg.to_string()),
        "render" => return Some(Step::Export(PathBuf::from(arg), env("RAZOR_SHOT_PRESET").unwrap_or_else(|| "youtube_1080p".into()))),
        // `fx:<id>`: what dropping an effects browser entry on V1 at the playhead does
        // (generators and shapes become items; `razor.shape.rect|ellipse|line`).
        // `fxdrop:<effects browser id>`: drop it on V1 at the playhead (`fx:` applies to the
        // selection instead).
        "fxdrop" => {
            let seq = app.cx.sequence();
            let item = seq.video_tracks.first().and_then(|t| t.item_at(app.cx.playhead).map(|i| t.items[i].id));
            let target = match (item, seq.video_tracks.first()) {
                (Some(i), _) => crate::panels::DropTarget::Item(i),
                (None, Some(t)) => crate::panels::DropTarget::Track { track: t.id, at: app.cx.playhead },
                (None, None) => return Some(Step::Wait(2)),
            };
            let ok = crate::panels::drop_effect(&mut app.cx, arg, target);
            eprintln!("script: fx {arg} -> {ok}");
        }
        // `shape:fill=#rrggbb|none,stroke=#rrggbb:<px>|none,radius=<px>,rect=x:y:w:h`: the
        // Inspector's shape controls on the selected shape, as one undo step.
        "shape" => {
            let seq = app.cx.seq;
            let Some(id) = app.cx.selection.items.first().copied() else {
                eprintln!("script: no shape selected");
                return Some(Step::Wait(2));
            };
            let Some(razor_core::ItemKind::Shape(mut sh)) = app.cx.sequence().item(id).map(|i| i.kind.clone()) else {
                eprintln!("script: selection isn't a shape");
                return Some(Step::Wait(2));
            };
            let color = |s: &str| -> Option<razor_core::Rgba> {
                let h = u32::from_str_radix(s.trim_start_matches('#'), 16).ok()?;
                Some(razor_core::Rgba::rgb(((h >> 16) & 255) as f32 / 255.0, ((h >> 8) & 255) as f32 / 255.0, (h & 255) as f32 / 255.0))
            };
            for kv in arg.split(',') {
                let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
                match k {
                    "fill" => sh.fill = color(v),
                    "stroke" => {
                        let (c, w) = v.split_once(':').unwrap_or((v, "4"));
                        sh.stroke = color(c).map(|c| (c, w.parse().unwrap_or(4.0)));
                    }
                    "radius" => {
                        if let razor_core::ShapeKind::Rect { corner_radius } = &mut sh.kind {
                            *corner_radius = v.parse().unwrap_or(0.0);
                        }
                    }
                    "rect" => {
                        let n: Vec<f64> = v.split(':').filter_map(|x| x.parse().ok()).collect();
                        if n.len() == 4 {
                            sh.rect = [n[0], n[1], n[2], n[3]];
                        }
                    }
                    _ => eprintln!("script: unknown shape field {k}"),
                }
            }
            app.cx.edit("Change shape", |p| p.update_item(seq, id, |it| it.kind = razor_core::ItemKind::Shape(sh)));
        }
        "save" => {
            app.cx.project_path = Some(PathBuf::from(arg));
            app.save(false, ctx);
            return Some(Step::Wait(30));
        }
        // GPU hiccups and crashes on purpose (wire/recover.rs): fires on the next UI frame.
        "fault" => match crate::wire::recover::Fault::parse(arg) {
            Some(f) => {
                app.faults.push(f);
                return Some(Step::Wait(30));
            }
            None => eprintln!("script: unknown fault {arg}"),
        },
        "snap" => {
            let base = std::env::var("RAZOR_SHOT").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("shot.png"));
            let stem = base.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            return Some(Step::Snap(base.with_file_name(format!("{stem}.{arg}.png"))));
        }
        name => match crate::shell::keymap::Action::from_name(name) {
            Some(a) => {
                app.run_action(ctx, a);
                return Some(Step::Wait(2));
            }
            None => eprintln!("script: unknown step {d}"),
        },
    }
    Some(Step::Wait(2))
}

/// A `RAZOR_SHOT_DO` action in fx-ui's word form (`fx <registry id> <secs>`, `select <secs>`,
/// `seek <secs>`): `fx` applies an effect, transition or generator the way a drop from the
/// Effects browser does and selects what it added. `run_do` sends steps without a colon here.
fn do_words(app: &mut RazorApp, action: &str) {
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
