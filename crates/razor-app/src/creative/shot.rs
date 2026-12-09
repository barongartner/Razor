//! Screenshot-mode steps for the creative tools (declared from main.rs, since it needs the
//! whole app and `examples/panels.rs` builds `creative` without it) (`RAZOR_SHOT`, see `wire/script.rs`). They run
//! after the shell's own steps (import, seek, cut), in this order:
//!
//! - `RAZOR_SHOT_PANEL=<title>|<title>`: bring panels forward (Templates, Voiceover, Smart
//!   Edits, Auto Reframe, Inspector).
//! - `RAZOR_SHOT_TEMPLATE=<id>`: add a template at the playhead and select it (the Inspector
//!   shows its fields; `RAZOR_SHOT_TEMPLATE_AT=<secs>` places it elsewhere).
//!   `RAZOR_SHOT_TEMPLATE_SET=<field>=<value>` then edits one field.
//! - `RAZOR_SHOT_ANALYSIS=<secs>`: wait up to that long for local analysis (silences,
//!   loudness, beats) on every media item.
//! - `RAZOR_SHOT_SMART=<op>`: open Smart Edits on an operation (silences, remix, beat, highlights,
//!   multicam, speech, gaps, scenes); `RAZOR_SHOT_SMART_APPLY=1` applies its preview.
//! - `RAZOR_SHOT_VOICE=<script>`: type a script in the Voiceover panel and Generate; waits for
//!   the job (it fails cleanly when the helper isn't there).
//! - `RAZOR_SHOT_MASK=person|object`: select the video clip under the playhead and start an AI
//!   mask (object: two clicks, include and exclude, are placed).
//! - `RAZOR_SHOT_REFRAME=sequence|clip`: run Auto Reframe at 9:16 and wait for it.
//! - `RAZOR_SHOT_ENHANCE=1`: add Enhance Speech to the audio clip under the playhead and select it.
//! - `RAZOR_SHOT_UNDO=<n>`: undo n steps (checks each action is one undo step).

use crate::creative::smart_plan::Op;
use crate::app::RazorApp;
use eframe::egui;
use razor_core::*;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub enum Step {
    Panels(Vec<String>),
    Template(String),
    TemplateSet(String, String),
    Analysis(Instant),
    Smart(Op),
    SmartApply(Instant),
    Voice(String),
    VoiceWait(Instant),
    Mask(String),
    Reframe(String),
    ReframeWait(Instant),
    Enhance,
    Undo(u32),
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

pub fn op_from_key(s: &str) -> Option<Op> {
    Some(match s.trim().to_lowercase().as_str() {
        "silences" | "silence" => Op::Silences,
        "remix" => Op::Remix,
        "beat" | "beats" => Op::BeatCut,
        "highlights" => Op::Highlights,
        "multicam" => Op::Multicam,
        "speech" => Op::TrimSpeech,
        "gaps" => Op::Gaps,
        "scenes" => Op::Scenes,
        _ => return None,
    })
}

pub fn steps_from_env() -> Vec<Step> {
    let mut v = Vec::new();
    if let Some(t) = env("RAZOR_SHOT_TEMPLATE") {
        v.push(Step::Template(t));
        if let Some((k, val)) = env("RAZOR_SHOT_TEMPLATE_SET").and_then(|s| s.split_once('=').map(|(a, b)| (a.to_string(), b.to_string()))) {
            v.push(Step::TemplateSet(k, val));
        }
    }
    if let Some(s) = env("RAZOR_SHOT_ANALYSIS").and_then(|s| s.parse::<f64>().ok()) {
        v.push(Step::Analysis(Instant::now() + Duration::from_secs_f64(s)));
    }
    if let Some(op) = env("RAZOR_SHOT_SMART").and_then(|s| op_from_key(&s)) {
        v.push(Step::Smart(op));
        if env("RAZOR_SHOT_SMART_APPLY").is_some() {
            v.push(Step::SmartApply(Instant::now()));
        }
    }
    if let Some(t) = env("RAZOR_SHOT_VOICE") {
        v.push(Step::Voice(t));
    }
    if let Some(m) = env("RAZOR_SHOT_MASK") {
        v.push(Step::Mask(m));
    }
    if let Some(r) = env("RAZOR_SHOT_REFRAME") {
        v.push(Step::Reframe(r));
    }
    if env("RAZOR_SHOT_ENHANCE").is_some() {
        v.push(Step::Enhance);
    }
    if let Some(n) = env("RAZOR_SHOT_UNDO").and_then(|s| s.parse().ok()) {
        v.push(Step::Undo(n));
    }
    // Panels last, so they're in front for the picture.
    if let Some(p) = env("RAZOR_SHOT_PANEL") {
        v.push(Step::Panels(p.split('|').map(|s| s.trim().to_string()).collect()));
    }
    v
}

fn item_under_playhead(app: &RazorApp, kind: TrackKind) -> Option<ItemId> {
    let s = app.cx.sequence();
    let t = app.cx.playhead;
    s.tracks().filter(|tr| tr.kind == kind).find_map(|tr| tr.item_at(t).map(|i| tr.items[i].id))
}

/// Run one step. Some(step) means "not done yet, ask again next frame".
pub fn run(app: &mut RazorApp, step: Step, ctx: &egui::Context) -> Option<Step> {
    match step {
        Step::Panels(names) => {
            for n in names {
                app.show_panel(&n);
            }
            None
        }
        Step::Template(id) => {
            let at = env("RAZOR_SHOT_TEMPLATE_AT").and_then(|v| v.parse::<f64>().ok()).map(Time::from_secs).unwrap_or(app.cx.playhead);
            let ok = crate::creative::templates::add(&mut app.cx, &id, None, at);
            eprintln!("script: template {id} added: {ok}; undo top {:?}", app.cx.history.undo_label());
            app.show_panel(crate::shell::pages::INSPECTOR);
            None
        }
        Step::TemplateSet(k, v) => {
            let seq = app.cx.seq;
            if let Some(item) = app.cx.selection.items.first().copied() {
                let mut ch = razor_templates::Fields::new();
                ch.insert(k.clone(), v.clone());
                let r = app.cx.edit(&format!("Edit {k}"), |p| razor_templates::update(p, seq, item, &ch));
                eprintln!("script: template field {k} = {v:?}: {}", if r.is_some() { "ok" } else { "failed" });
            }
            None
        }
        Step::Analysis(until) => {
            let done = app.cx.project.media.iter().filter(|m| m.info.has_audio()).all(|m| m.analysis_done(AnalysisKind::Silences).is_some() && m.analysis_done(AnalysisKind::Loudness).is_some());
            if !done && Instant::now() < until {
                ctx.request_repaint_after(Duration::from_millis(100));
                return Some(Step::Analysis(until));
            }
            for m in &app.cx.project.media {
                let have: Vec<String> = m.analysis.iter().map(|(k, e)| format!("{k:?}={:?}", e.status)).collect();
                eprintln!("script: analysis for {}: {}", m.name, have.join(", "));
            }
            None
        }
        Step::Smart(op) => {
            app.cx.panels.creative.smart.open(op);
            app.show_panel(crate::creative::SMART);
            eprintln!("script: Smart Edits on {}", op.label());
            None
        }
        Step::SmartApply(started) => {
            let st = &mut app.cx.panels.creative.smart;
            let seq = app.cx.seq;
            let pv = crate::creative::smart_plan::preview(&app.cx.project, seq, &app.cx.selection.items, app.cx.playhead, st.op, &st.params, &mut Default::default());
            if !pv.ready() {
                if started.elapsed() < Duration::from_secs(20) && !pv.missing.is_empty() {
                    ctx.request_repaint_after(Duration::from_millis(200));
                    return Some(Step::SmartApply(started));
                }
                eprintln!("script: smart preview not ready: {:?} {:?} missing {:?}", pv.problem, pv.lines, pv.missing);
                return None;
            }
            let before = app.cx.sequence().duration();
            eprintln!("script: smart preview: {}", pv.lines.join(" | "));
            let label = pv.plan.label.clone();
            let rep = app.cx.edit(&label, |p| crate::creative::smart_plan::apply(p, seq, &pv));
            eprintln!(
                "script: applied {label}: {:?}; sequence {:.2} s -> {:.2} s; undo top {:?}",
                rep.map(|r| (r.created.len(), r.touched.len())),
                before.secs(),
                app.cx.sequence().duration().secs(),
                app.cx.history.undo_label()
            );
            None
        }
        Step::Voice(text) => {
            app.cx.panels.creative.voice.draft = Some(text.clone());
            let job = crate::creative::voiceover::generator(&app.cx.project).generate(&razor_voice::VoiceRequest::new(text, "af_heart", 1.0));
            let (seq, at) = (app.cx.seq, app.cx.playhead);
            app.cx.panels.creative.voice.running = Some(crate::creative::voiceover::Running { job, seq, at, captions: true, started: Instant::now() });
            app.show_panel(crate::creative::VOICEOVER);
            Some(Step::VoiceWait(Instant::now() + Duration::from_secs(60)))
        }
        Step::VoiceWait(until) => {
            if app.cx.panels.creative.voice.running.is_some() && Instant::now() < until {
                ctx.request_repaint_after(Duration::from_millis(200));
                return Some(Step::VoiceWait(until));
            }
            match &app.cx.panels.creative.voice.last {
                Some(Ok((r, items))) => eprintln!("script: voiceover {} placed as {} items", r.name, items.len()),
                Some(Err(e)) => eprintln!("script: voiceover failed: {e}"),
                None => eprintln!("script: voiceover still running"),
            }
            None
        }
        Step::Mask(kind) => {
            let Some(item) = item_under_playhead(app, TrackKind::Video) else {
                eprintln!("script: no video clip under the playhead for a mask");
                return None;
            };
            app.cx.selection.items = vec![item];
            let it = app.cx.sequence().item(item).cloned().unwrap();
            let effect = crate::creative::masks::mask_targets(&it).last().map(|t| t.0).unwrap();
            if kind == "object" {
                let at = app.cx.playhead - it.start;
                let points = vec![MattePoint { x: 0.4, y: 0.45, include: true }, MattePoint { x: 0.8, y: 0.2, include: false }];
                app.cx.panels.creative.masks.picking = Some(crate::creative::masks::Picking { item, effect, at, points });
            } else {
                crate::creative::masks::submit(&mut app.cx, item, effect, MatteKind::Person, None, MatteRefine::suggested(MatteKind::Person), None);
            }
            app.show_panel(crate::shell::pages::INSPECTOR);
            eprintln!("script: AI mask {kind} on {item}");
            None
        }
        Step::Reframe(target) => {
            let clip = target == "clip";
            if clip {
                app.cx.selection.items = item_under_playhead(app, TrackKind::Video).into_iter().collect();
            }
            let t = if clip { crate::creative::reframe::Target::Clip } else { crate::creative::reframe::Target::Sequence };
            let item = app.cx.selection.items.first().copied();
            let project = app.cx.project.clone();
            let seq = app.cx.seq;
            app.cx.panels.creative.reframe.start_for_script(&project, seq, t, item);
            app.show_panel(crate::creative::REFRAME);
            Some(Step::ReframeWait(Instant::now() + Duration::from_secs(90)))
        }
        Step::ReframeWait(until) => {
            if app.cx.panels.creative.reframe.run.is_some() && Instant::now() < until {
                ctx.request_repaint_after(Duration::from_millis(200));
                return Some(Step::ReframeWait(until));
            }
            let s = app.cx.sequence();
            eprintln!("script: reframe {:?}; now on {} ({} x {}); undo top {:?}", app.cx.panels.creative.reframe.last, s.name, s.settings.width, s.settings.height, app.cx.history.undo_label());
            None
        }
        Step::Enhance => {
            let Some(item) = item_under_playhead(app, TrackKind::Audio) else {
                eprintln!("script: no audio clip under the playhead");
                return None;
            };
            let seq = app.cx.seq;
            let r = app.cx.edit("Add Enhance Speech", |p| p.add_effect(seq, item, "razor.audio.enhance_speech", None));
            app.cx.selection.items = vec![item];
            app.show_panel(crate::shell::pages::INSPECTOR);
            eprintln!("script: Enhance Speech on {item}: {}", r.is_some());
            None
        }
        Step::Undo(n) => {
            for _ in 0..n {
                let label = app.cx.history.undo_label().map(|s| s.to_string());
                let ok = app.cx.history.undo(&mut app.cx.project);
                eprintln!("script: undo {label:?}: {ok}");
            }
            app.cx.prune_selection();
            None
        }
    }
}
