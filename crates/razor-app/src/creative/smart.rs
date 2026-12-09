//! Smart Edits panel (Edit > Smart): pick an operation, see what it will do (cuts, time saved,
//! shots), then apply it as one undo step. Inputs come from razor-analysis results on the media;
//! when one is missing the panel says which and offers to run it.

use super::smart_plan::{self, BeatMode, Cache, Op, Params, Preview};
use super::ui::{self as cui, dim, faint, small};
use crate::ctx::AppCtx;
use crate::panel::Panel;
use crate::theme;
use eframe::egui::{self, RichText, Ui, vec2};
use razor_core::{AnalysisKind, ItemId, Time};
use razor_smart::HighlightOrder;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
struct Key {
    op: Op,
    params: Params,
    revision: u64,
    seq: razor_core::SequenceId,
    selection: Vec<ItemId>,
}

/// Shared so the Edit menu can open the panel on an operation.
pub struct State {
    pub op: Op,
    pub params: Params,
    cache: Cache,
    preview: Option<(Key, Instant, Preview)>,
    /// What the last Apply did.
    pub last: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        State { op: Op::Silences, params: Params::default(), cache: Cache::default(), preview: None, last: None }
    }
}

impl State {
    pub fn open(&mut self, op: Op) {
        self.op = op;
        self.preview = None;
        self.last = None;
    }
}

fn kind_name(k: AnalysisKind) -> &'static str {
    match k {
        AnalysisKind::Transcript => "transcript",
        AnalysisKind::Silences => "silences",
        AnalysisKind::Loudness => "loudness",
        AnalysisKind::Beats => "beats",
        AnalysisKind::Scenes => "scene cuts",
        _ => "analysis",
    }
}

#[derive(Default)]
pub struct SmartPanel;

impl Panel for SmartPanel {
    fn title(&self) -> &str {
        super::SMART
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| draw(ui, cx));
    }
}

fn draw(ui: &mut Ui, cx: &mut AppCtx) {
    ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
    let st = &mut cx.panels.creative.smart;
    egui::ComboBox::from_id_salt("smart-op").selected_text(RichText::new(st.op.label()).font(theme::medium(12.0))).width(ui.available_width().min(300.0)).show_ui(ui, |ui| {
        for op in Op::ALL {
            if ui.selectable_label(st.op == op, small(op.label())).clicked() {
                st.op = op;
                st.last = None;
            }
        }
    });
    ui.label(faint(st.op.blurb()));
    ui.add_space(2.0);
    params_ui(ui, st.op, &mut st.params);
    ui.add_space(4.0);

    // Preview, recomputed when anything it depends on changes (and every 2 s while waiting on
    // analysis, which lands in the project without a revision bump).
    let key = Key { op: st.op, params: st.params.clone(), revision: cx.project.revision, seq: cx.seq, selection: cx.selection.items.clone() };
    let stale = match &st.preview {
        Some((k, at, pv)) => *k != key || (!pv.missing.is_empty() && at.elapsed() > Duration::from_secs(2)),
        None => true,
    };
    if stale {
        let pv = smart_plan::preview(&cx.project, cx.seq, &cx.selection.items, cx.playhead, st.op, &st.params, &mut st.cache);
        st.preview = Some((key, Instant::now(), pv));
    }
    if st.preview.as_ref().map(|p| !p.2.missing.is_empty()).unwrap_or(false) {
        ui.ctx().request_repaint_after(Duration::from_secs(2));
    }
    let pv = st.preview.as_ref().map(|p| p.2.clone()).unwrap_or_default();

    cui::title(ui, "Preview");
    egui::Frame::new().fill(theme::BG0).corner_radius(3).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        if let Some(p) = &pv.problem {
            ui.label(small(p).color(theme::TEXT_DIM));
        }
        for l in &pv.lines {
            ui.label(small(l).color(theme::TEXT));
        }
        if pv.problem.is_none() && pv.lines.is_empty() && pv.missing.is_empty() {
            ui.label(dim("Nothing to do."));
        }
    });
    let mut run: Vec<(razor_core::MediaId, AnalysisKind)> = Vec::new();
    if !pv.missing.is_empty() {
        cui::note(ui, egui::Color32::from_rgb(0xE8, 0xD1, 0x3A), |ui| {
            ui.label(small("Needs analysis first:").color(theme::TEXT));
            for m in pv.missing.iter().take(8) {
                ui.label(faint(format!("{}: {}{}", m.name, kind_name(m.kind), if m.pending { " (running)" } else { "" })));
            }
            if pv.missing.len() > 8 {
                ui.label(faint(format!("and {} more", pv.missing.len() - 8)));
            }
            let todo: Vec<_> = pv.missing.iter().filter(|m| !m.pending).collect();
            if !todo.is_empty() {
                let helper = todo.iter().any(|m| matches!(m.kind, AnalysisKind::Transcript | AnalysisKind::Scenes));
                if ui.button(small(format!("Run Analysis ({})", todo.len()))).on_hover_text(if helper { "Transcripts and scene cuts run on the render helper; silences, loudness and beats run here" } else { "Runs here, in the background" }).clicked() {
                    run = todo.iter().map(|m| (m.media, m.kind)).collect();
                }
            }
        });
    }
    if !run.is_empty() {
        match cx.panels.hooks.analysis.as_mut() {
            Some(a) => {
                for (m, k) in &run {
                    a.request(*m, *k);
                }
                cx.commands.push(crate::ctx::Command::Status(format!("Queued {} analysis jobs", run.len())));
            }
            None => cx.commands.push(crate::ctx::Command::Status("Analysis isn't connected in this build".into())),
        }
    }
    ui.add_space(4.0);
    let st = &mut cx.panels.creative.smart;
    let mut apply = false;
    ui.horizontal(|ui| {
        let label = if pv.plan.label.is_empty() { "Apply".to_string() } else { format!("Apply: {}", pv.plan.label) };
        apply = cui::primary(ui, &label, pv.ready()).on_hover_text("One undo step takes it all back").clicked();
        if ui.small_button("Refresh").clicked() {
            st.preview = None;
        }
    });
    if let Some(l) = &st.last {
        ui.label(faint(l));
    }
    if apply {
        let seq = cx.seq;
        let label = pv.plan.label.clone();
        if let Some(rep) = cx.edit(&label, |p| smart_plan::apply(p, seq, &pv)) {
            cx.highlight.extend(rep.created.iter().chain(rep.touched.iter()).copied());
            let mut msg = format!("{label}: {} new, {} changed", rep.created.len(), rep.touched.len());
            if rep.removed > Time::ZERO {
                msg.push_str(&format!(", {} removed", smart_plan::dur(rep.removed)));
            }
            if !rep.notes.is_empty() {
                msg.push_str(&format!(" ({})", rep.notes.join("; ")));
            }
            cx.prune_selection();
            cx.status(msg.clone());
            let st = &mut cx.panels.creative.smart;
            st.last = Some(msg);
            st.preview = None;
        }
    }
}

fn params_ui(ui: &mut Ui, op: Op, p: &mut Params) {
    egui::Grid::new(("smart-params", op as u8)).num_columns(2).spacing(vec2(10.0, 4.0)).show(ui, |ui| match op {
        Op::Silences => {
            ui.label(dim("Cut"));
            ui.horizontal(|ui| {
                ui.checkbox(&mut p.cut_silences, small("Silences"));
                ui.checkbox(&mut p.cut_fillers, small("Filler words"));
            });
            ui.end_row();
            ui.label(dim("Shortest silence"));
            ui.add(egui::Slider::new(&mut p.min_silence, 0.2..=3.0).step_by(0.05).suffix(" s"));
            ui.end_row();
            ui.label(dim("Keep around speech"));
            ui.add(egui::Slider::new(&mut p.padding, 0.0..=0.6).step_by(0.01).suffix(" s"));
            ui.end_row();
        }
        Op::Remix => {
            ui.label(dim("Target length"));
            ui.add(egui::Slider::new(&mut p.remix_target, 5.0..=600.0).logarithmic(true).step_by(0.5).suffix(" s"));
            ui.end_row();
            ui.label(dim("Presets"));
            ui.horizontal(|ui| {
                for v in [15.0, 30.0, 60.0, 90.0] {
                    if ui.small_button(format!("{v:.0} s")).clicked() {
                        p.remix_target = v;
                    }
                }
            });
            ui.end_row();
        }
        Op::BeatCut => {
            ui.label(dim("Mode"));
            ui.horizontal(|ui| {
                ui.radio_value(&mut p.beat_mode, BeatMode::Snap, small("Snap cuts to beats"));
                ui.radio_value(&mut p.beat_mode, BeatMode::Montage, small("Montage from selected"));
            });
            ui.end_row();
            if p.beat_mode == BeatMode::Snap {
                ui.label(dim("Sound"));
                ui.checkbox(&mut p.beat_picture_only, small("Picture only (L and J cuts)"))
                    .on_hover_text("Move only the picture edge and leave each shot's sound where it is. Off: sound moves with its picture.");
                ui.end_row();
            }
            if p.beat_mode == BeatMode::Montage {
                ui.label(dim("Beats per shot"));
                ui.add(egui::Slider::new(&mut p.beats_per_shot, 1..=16));
                ui.end_row();
            }
        }
        Op::Highlights => {
            ui.label(dim("Target length"));
            ui.add(egui::Slider::new(&mut p.highlight_target, 5.0..=300.0).logarithmic(true).step_by(0.5).suffix(" s"));
            ui.end_row();
            ui.label(dim("Order"));
            ui.horizontal(|ui| {
                ui.radio_value(&mut p.highlight_order, HighlightOrder::Chronological, small("In order"));
                ui.radio_value(&mut p.highlight_order, HighlightOrder::ByScore, small("Best first"));
                ui.radio_value(&mut p.highlight_order, HighlightOrder::HookFirst, small("Hook first"));
            });
            ui.end_row();
        }
        Op::Multicam => {
            ui.label(dim("Wide angle"));
            let mut n = p.wide_angle.map(|w| w as i32 + 1).unwrap_or(0);
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut n).range(0..=16).custom_formatter(|v, _| if v < 0.5 { "named wide".into() } else { format!("angle {v:.0}") }));
            });
            p.wide_angle = (n > 0).then(|| (n - 1) as u32);
            ui.end_row();
            ui.label(dim("Reactions"));
            ui.checkbox(&mut p.reactions, small("Cut to listeners on long answers"));
            ui.end_row();
        }
        Op::TrimSpeech => {
            ui.label(dim("Silent shots"));
            ui.checkbox(&mut p.remove_silent_shots, small("Remove shots with no speech"));
            ui.end_row();
        }
        Op::Gaps => {
            ui.label(dim("Shortest gap"));
            ui.add(egui::Slider::new(&mut p.min_gap, 0.0..=2.0).step_by(0.01).suffix(" s"));
            ui.end_row();
        }
        Op::Scenes => {
            ui.label(dim("Shortest shot"));
            ui.add(egui::Slider::new(&mut p.min_shot, 0.1..=3.0).step_by(0.05).suffix(" s"));
            ui.end_row();
        }
    });
}
