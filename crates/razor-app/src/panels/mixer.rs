//! Audio track mixer: a strip per audio track (track effects, pan, mute, solo, fader, meter)
//! and the master bus with loudness (LUFS). Meters and loudness come from the `MeterSource`
//! hook; without it the bars stay dark and the master says so.

use super::edit::{self, Change};
use super::hooks::Meter;
use super::style::{self, ROW_H};
use super::widgets::{ValueSlider, dial, fader};
use crate::ctx::AppCtx;
use crate::panel::Panel;
use eframe::egui::{self, Color32, Id, Rect, Sense, Stroke, Ui, pos2, vec2};
use razor_core::registry::{self, Category, EffectKind};
use razor_core::*;

#[derive(Default)]
pub struct Mixer {
    acts: Vec<Act>,
}

enum Act {
    Volume(TrackId, Change<f32>),
    Pan(TrackId, Change<f32>),
    Mute(TrackId, bool),
    Solo(TrackId, bool),
    AddFx(TrackId, &'static str),
    RemoveFx(TrackId, EffectId),
    ToggleFx(TrackId, EffectId),
    Master(Change<f32>),
    ResetLoudness,
}

const STRIP_W: f32 = 76.0;
const MASTER_W: f32 = 132.0;

impl Panel for Mixer {
    fn title(&self) -> &str {
        "Audio Mixer"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        self.draw(ui, cx);
        if cx.playing && cx.panels.hooks.meters.is_some() {
            ui.ctx().request_repaint();
        }
        let seq = cx.seq;
        for a in std::mem::take(&mut self.acts) {
            match a {
                Act::Volume(t, ch) => edit::apply(cx, "Track volume", ch, |p, v| p.update_track(seq, t, |tr| tr.volume_db = v)),
                Act::Pan(t, ch) => edit::apply(cx, "Track pan", ch, |p, v| p.update_track(seq, t, |tr| tr.pan = v)),
                Act::Mute(t, on) => {
                    cx.edit(if on { "Mute track" } else { "Unmute track" }, |p| p.update_track(seq, t, |tr| tr.muted = on));
                }
                Act::Solo(t, on) => {
                    cx.edit(if on { "Solo track" } else { "Unsolo track" }, |p| p.update_track(seq, t, |tr| tr.solo = on));
                }
                Act::AddFx(t, kind) => {
                    let name = registry::get(kind).map(|d| d.name).unwrap_or(kind);
                    cx.edit(&format!("Add {name} to track"), |p| {
                        let e = p.new_effect(kind).ok_or_else(|| EditError::NotFound(kind.to_string()))?;
                        p.update_track(seq, t, |tr| tr.effects.push(e))
                    });
                }
                Act::RemoveFx(t, e) => {
                    cx.edit("Remove track effect", |p| p.update_track(seq, t, |tr| tr.effects.retain(|x| x.id != e)));
                }
                Act::ToggleFx(t, e) => {
                    cx.edit("Bypass track effect", |p| {
                        p.update_track(seq, t, |tr| {
                            if let Some(x) = tr.effects.iter_mut().find(|x| x.id == e) {
                                x.enabled = !x.enabled;
                            }
                        })
                    });
                }
                Act::Master(ch) => edit::apply(cx, "Master volume", ch, |p, v| p.set_master_volume(seq, v)),
                Act::ResetLoudness => {
                    if let Some(m) = cx.panels.hooks.meters.as_mut() {
                        m.reset();
                    }
                }
            }
        }
    }
}

/// Paint the dB scale, the fader and the meter into `rect`; returns the fader's change.
fn fader_block(ui: &mut Ui, id: Id, rect: Rect, db: f32, meter: Option<&Meter>, meter_w: f32) -> Option<f32> {
    let scale_w = 22.0;
    let fader_w = 22.0;
    let travel = Rect::from_min_max(pos2(rect.left(), rect.top() + 6.0), pos2(rect.right(), rect.bottom() - 6.0));
    let scale = Rect::from_min_size(rect.min, vec2(scale_w, rect.height()));
    fader::paint_scale(ui.painter(), scale, travel, style::dim(ui));
    let fr = Rect::from_min_size(pos2(rect.left() + scale_w + 4.0, rect.top()), vec2(fader_w, rect.height()));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(fr).id_salt(id.with("fader_ui")));
    let (_, nv) = fader::fader(&mut child, id.with("fader"), db, fr.size());
    let mr = Rect::from_min_size(pos2(fr.right() + 4.0, rect.top()), vec2(meter_w, rect.height()));
    fader::paint_meter(ui.painter(), mr, travel, meter, Color32::from_gray(22));
    nv
}

impl Mixer {
    fn draw(&mut self, ui: &mut Ui, cx: &AppCtx) {
        let s = cx.sequence();
        let meters = cx.panels.hooks.meters.as_ref();
        let h = ui.available_height().max(260.0);
        egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let any_solo = s.audio_tracks.iter().any(|t| t.solo);
                for t in &s.audio_tracks {
                    let (rect, _) = ui.allocate_exact_size(vec2(STRIP_W, h), Sense::hover());
                    let mut strip = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(3.0, 0.0))).layout(egui::Layout::top_down(egui::Align::Min)).id_salt(("strip", t.id)));
                    ui.painter().rect_filled(rect, 3.0, ui.visuals().widgets.noninteractive.bg_fill);
                    let silenced = t.muted || (any_solo && !t.solo);
                    self.strip(&mut strip, t, meters.and_then(|m| m.track(t.id)), silenced);
                }
                ui.add_space(6.0);
                let (rect, _) = ui.allocate_exact_size(vec2(MASTER_W, h), Sense::hover());
                ui.painter().rect_filled(rect, 3.0, ui.visuals().widgets.noninteractive.bg_fill);
                let mut m = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(4.0, 0.0))).layout(egui::Layout::top_down(egui::Align::Min)).id_salt("master_strip"));
                self.master(&mut m, s, cx);
            });
        });
    }

    fn strip(&mut self, ui: &mut Ui, t: &Track, meter: Option<Meter>, silenced: bool) {
        ui.spacing_mut().item_spacing = vec2(2.0, 3.0);
        let id = Id::unique(("mixer", t.id));
        // Name.
        let (nr, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());
        ui.painter().text(nr.center(), egui::Align2::CENTER_CENTER, &t.name, style::body(), style::text(ui));
        // Track effects.
        let fx_h = 4.0 * 17.0;
        let (fr, _) = ui.allocate_exact_size(vec2(ui.available_width(), fx_h), Sense::hover());
        ui.painter().rect_filled(fr, 2.0, style::well(ui));
        let mut fx_ui = ui.new_child(egui::UiBuilder::new().max_rect(fr.shrink(2.0)).id_salt(id.with("fx")));
        fx_ui.spacing_mut().item_spacing.y = 1.0;
        for e in t.effects.iter().take(3) {
            let name = registry::get(&e.kind).map(|d| d.name).unwrap_or(&e.kind);
            let col = if e.enabled { style::text(&fx_ui) } else { style::dim(&fx_ui) };
            let r = fx_ui.add(egui::Label::new(egui::RichText::new(name).font(egui::FontId::proportional(10.0)).color(col)).truncate().sense(Sense::click()));
            if r.clicked() {
                self.acts.push(Act::ToggleFx(t.id, e.id));
            }
            r.on_hover_text("Click: bypass on/off").context_menu(|ui| {
                if ui.button("Remove").clicked() {
                    self.acts.push(Act::RemoveFx(t.id, e.id));
                    ui.close();
                }
            });
        }
        if t.effects.len() > 3 {
            fx_ui.label(egui::RichText::new(format!("{} more", t.effects.len() - 3)).font(egui::FontId::proportional(10.0)).color(style::dim(&fx_ui)));
        }
        let plus = crate::icons::image(fx_ui.ctx(), "add", style::dim(&fx_ui));
        fx_ui.menu_image_text_button(plus, egui::RichText::new("Effect").font(egui::FontId::proportional(10.0)).color(style::dim(&fx_ui)), |ui| {
            for d in registry::of_kind(EffectKind::Audio).filter(|d| d.category != Category::Intrinsic) {
                if ui.button(d.name).on_hover_text(d.description).clicked() {
                    self.acts.push(Act::AddFx(t.id, d.id));
                    ui.close();
                }
            }
        });
        // Pan.
        ui.vertical_centered(|ui| {
            let (_, nv) = dial::pan_knob(ui, id.with("pan"), t.pan, 30.0);
            let ch = edit::track(ui, id.with("pan_ch"), &t.pan, nv);
            if !ch.is_none() {
                self.acts.push(Act::Pan(t.id, ch));
            }
            ui.label(egui::RichText::new(dial::pan_text(t.pan)).font(egui::FontId::proportional(10.0)).color(style::dim(ui)));
        });
        // Mute / solo.
        ui.horizontal(|ui| {
            let w = ((ui.available_width() - 2.0) / 2.0).max(8.0);
            let idle = ui.visuals().widgets.inactive.bg_fill;
            let m = ui.add_sized(vec2(w, 18.0), egui::Button::new("").fill(if t.muted { crate::theme::MUTE_ON } else { idle }));
            crate::icons::draw(ui.painter(), m.rect, "mute", if t.muted { crate::theme::TEXT_ON_ACCENT } else { style::text(ui) });
            if m.on_hover_text("Mute").clicked() {
                self.acts.push(Act::Mute(t.id, !t.muted));
            }
            let s = ui.add_sized(vec2(w, 18.0), egui::Button::new("").fill(if t.solo { crate::theme::ACCENT } else { idle }));
            crate::icons::draw(ui.painter(), s.rect, "solo", if t.solo { crate::theme::TEXT_ON_ACCENT } else { style::text(ui) });
            if s.on_hover_text("Solo").clicked() {
                self.acts.push(Act::Solo(t.id, !t.solo));
            }
        });
        // Level readout (double-click to type), then fader and meter fill the rest.
        let lid = id.with("level");
        let (_, typed) = ValueSlider::new(t.volume_db as f64, fader::FLOOR_DB as f64, fader::TOP_DB as f64).soft(Some((-60.0, 6.0))).step(0.1).unit("dB").show(ui, lid.with("v"));
        let rect = ui.available_rect_before_wrap();
        let block = Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom() - 4.0));
        ui.allocate_rect(block, Sense::hover());
        let dragged = fader_block(ui, id, block, t.volume_db, meter.as_ref(), 14.0);
        if silenced {
            ui.painter().rect_filled(block, 0.0, Color32::from_black_alpha(90));
        }
        let new = dragged.or(typed.map(|v| fader::tidy_db(v as f32)));
        let ch = edit::track(ui, lid, &t.volume_db, new);
        if !ch.is_none() {
            self.acts.push(Act::Volume(t.id, ch));
        }
    }

    fn master(&mut self, ui: &mut Ui, s: &Sequence, cx: &AppCtx) {
        ui.spacing_mut().item_spacing = vec2(2.0, 3.0);
        let meters = cx.panels.hooks.meters.as_ref();
        let (nr, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());
        ui.painter().text(nr.center(), egui::Align2::CENTER_CENTER, "Master", style::body(), style::text(ui));
        // Loudness readout.
        let (lr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 96.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(lr, 2.0, style::well(ui));
        match meters.and_then(|m| m.loudness()) {
            Some(l) => {
                let fmt = |v: f32| if v <= -70.0 { "--".to_string() } else { format!("{v:.1}") };
                let big = if l.integrated <= -70.0 { "--".to_string() } else { format!("{:.1}", l.integrated) };
                let col = if l.integrated > -13.0 { style::BAD } else if l.integrated >= -15.0 { style::GOOD } else { style::text(ui) };
                p.text(pos2(lr.left() + 6.0, lr.top() + 4.0), egui::Align2::LEFT_TOP, "INTEGRATED", egui::FontId::proportional(9.0), style::dim(ui));
                p.text(pos2(lr.left() + 6.0, lr.top() + 15.0), egui::Align2::LEFT_TOP, format!("{big} LUFS"), egui::FontId::proportional(16.0), col);
                let rows = [("Short-term", fmt(l.short_term)), ("Momentary", fmt(l.momentary)), ("Range LU", format!("{:.1}", l.range)), ("True peak", fmt(l.true_peak))];
                for (i, (k, v)) in rows.iter().enumerate() {
                    let y = lr.top() + 40.0 + i as f32 * 13.0;
                    p.text(pos2(lr.left() + 6.0, y), egui::Align2::LEFT_TOP, *k, egui::FontId::proportional(9.5), style::dim(ui));
                    let vc = if *k == "True peak" && l.true_peak > -1.0 { style::BAD } else { style::text(ui) };
                    p.text(pos2(lr.right() - 6.0, y), egui::Align2::RIGHT_TOP, v, egui::FontId::monospace(9.5), vc);
                }
            }
            None => {
                p.text(lr.center() - vec2(0.0, 6.0), egui::Align2::CENTER_CENTER, "Loudness", style::small(), style::dim(ui));
                p.text(lr.center() + vec2(0.0, 8.0), egui::Align2::CENTER_CENTER, "not connected", style::small(), style::dim(ui));
            }
        }
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Target -14 LUFS").font(egui::FontId::proportional(9.5)).color(style::dim(ui)));
            ui.add_enabled_ui(meters.is_some(), |ui| {
                if ui.small_button(egui::RichText::new("Reset").font(egui::FontId::proportional(9.5))).on_hover_text("Restart integrated loudness and clip lights").clicked() {
                    self.acts.push(Act::ResetLoudness);
                }
            });
        });
        let lid = Id::unique("master_level");
        let (_, typed) = ValueSlider::new(s.master_volume_db as f64, fader::FLOOR_DB as f64, fader::TOP_DB as f64).soft(Some((-60.0, 6.0))).step(0.1).unit("dB").show(ui, lid.with("v"));
        let rect = ui.available_rect_before_wrap();
        let block = Rect::from_min_max(rect.min + vec2(18.0, 0.0), pos2(rect.right(), rect.bottom() - 4.0));
        ui.allocate_rect(Rect::from_min_max(rect.min, block.max), Sense::hover());
        let m = meters.and_then(|m| m.master());
        let dragged = fader_block(ui, lid, block, s.master_volume_db, m.as_ref(), 30.0);
        if meters.is_none() {
            let mr = Rect::from_min_size(pos2(block.left() + 52.0, block.center().y - 30.0), vec2(30.0, 60.0));
            ui.painter().text(mr.center(), egui::Align2::CENTER_CENTER, "no\nmeter", egui::FontId::proportional(9.0), style::dim(ui));
        }
        let new = dragged.or(typed.map(|v| fader::tidy_db(v as f32)));
        let ch = edit::track(ui, lid, &s.master_volume_db, new);
        if !ch.is_none() {
            self.acts.push(Act::Master(ch));
        }
        let _ = Stroke::NONE;
    }
}
