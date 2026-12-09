//! Inspector: everything about the selected item or transition. Item header (name, enabled,
//! speed), the title / shape / generator settings for those kinds, then the effect stack with
//! a control per registry parameter, keyframe buttons, reorder by dragging the grip, and an
//! Add Effect picker with search.

use super::edit::{self, Change};
use super::param_ui::{self, Browse, Owner, ParamAction, RowCtx};
use super::style::{self, Icon, ROW_H, row};
use super::widgets::text_style::{color_button, text_style_ui};
use super::widgets::{ValueSlider, curve, timecode};
use crate::ctx::AppCtx;
use crate::panel::Panel;
use eframe::egui::{self, Id, Ui, vec2};
use razor_core::registry::{self, Category, EffectKind, Hint, ParamDescriptor};
use razor_core::*;

#[derive(Default)]
pub struct Inspector {
    acts: Vec<ParamAction>,
    item_acts: Vec<Act>,
    browse: Option<Browse>,
    add_search: String,
    style_name: String,
    /// Which curve each multi-curve effect shows (per-channel tabs).
    curve_tab: std::collections::HashMap<EffectId, &'static str>,
    /// Template fields, AI masks and AI audio state (crate::creative).
    creative: crate::creative::InspectorExtras,
    /// A fade length typed in the audio clip's Fades rows (gaps/audio_clip.rs).
    fade_edit: Option<crate::gaps::audio_clip::FadeEdit>,
}

/// Effect being dragged to a new place in the stack.
#[derive(Clone, Copy, Debug)]
struct ReorderDrag {
    item: ItemId,
    effect: EffectId,
}

enum Act {
    Rename(ItemId, Change<String>),
    Enabled(ItemId, bool),
    Speed(ItemId, f64, bool),
    EffectEnabled(ItemId, EffectId, bool),
    RemoveEffect(ItemId, EffectId),
    ResetEffect(ItemId, EffectId),
    MoveEffect(ItemId, EffectId, usize),
    AddEffect(ItemId, &'static str),
    Title(ItemId, Change<Title>, &'static str),
    Shape(ItemId, Change<Shape>),
    SaveStyle(TextStyle, String),
    TransitionDuration(TransitionId, Change<Time>),
    TransitionAlign(TransitionId, TransitionAlign),
    TransitionKind(TransitionId, &'static str),
    RemoveTransition(TransitionId),
}

impl Panel for Inspector {
    fn title(&self) -> &str {
        "Inspector"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 2.0);
            self.draw(ui, cx);
        });
        self.apply(ui.ctx(), cx);
        self.creative.apply(cx);
        if let Some(e) = self.fade_edit.take() {
            let seq = cx.seq;
            cx.edit(if e.head { "Fade In" } else { "Fade Out" }, |p| crate::gaps::audio_clip::set_fade(p, seq, e));
        }
    }
}

impl Inspector {
    fn draw(&mut self, ui: &mut Ui, cx: &AppCtx) {
        let Some(s) = cx.project.sequence(cx.seq) else { return };
        if let Some(tid) = cx.selection.transition {
            if let Some((track, x)) = s.tracks().find_map(|t| t.transitions.iter().find(|x| x.id == tid).map(|x| (t, x))) {
                self.transition_ui(ui, cx, s, track, x);
                return;
            }
        }
        let Some(item) = cx.selection.items.iter().find_map(|id| s.item(*id)) else {
            style::empty_note(ui, "Nothing selected", "Select a clip, title or transition on the timeline to see its settings here.");
            return;
        };
        let track = s.track_of(item.id).unwrap();
        self.item_ui(ui, cx, s, track, item);
    }

    fn item_ui(&mut self, ui: &mut Ui, cx: &AppCtx, s: &Sequence, track: &Track, item: &Item) {
        let rate = s.settings.rate;
        let local = (cx.playhead - item.start).clamp(Time::ZERO, item.duration);
        let n_sel = cx.selection.items.len();

        // Header: label, name, enabled.
        ui.horizontal(|ui| {
            style::label_dot(ui, item.label);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut en = item.enabled;
                if ui.checkbox(&mut en, egui::RichText::new("Enabled").font(style::small())).changed() {
                    self.item_acts.push(Act::Enabled(item.id, en));
                }
                let mut name = item.name.clone();
                let r = ui.add(egui::TextEdit::singleline(&mut name).font(egui::FontId::proportional(13.0)).desired_width(f32::INFINITY));
                let ch = edit::track_with(ui, r.id, &item.name, r.changed().then_some(name), r.has_focus());
                if !ch.is_none() {
                    self.item_acts.push(Act::Rename(item.id, ch));
                }
            });
        });
        let what = match &item.kind {
            ItemKind::Media { media, .. } => {
                let m = cx.project.media(*media);
                format!("{} clip  -  {}", if track.kind == TrackKind::Video { "Video" } else { "Audio" }, m.map(|m| m.name.as_str()).unwrap_or("missing media"))
            }
            ItemKind::Nested { sequence, .. } => format!("Nested  -  {}", cx.project.sequence(*sequence).map(|q| q.name.as_str()).unwrap_or("?")),
            ItemKind::Multicam { multicam, angle, .. } => {
                let mc = cx.project.multicam(*multicam);
                let an = mc.and_then(|m| m.angles.get(*angle as usize)).map(|a| a.name.as_str()).unwrap_or("?");
                format!("Multicam  -  {}  -  angle {}", mc.map(|m| m.name.as_str()).unwrap_or("?"), an)
            }
            ItemKind::Title(_) => "Title".to_string(),
            ItemKind::Shape(_) => "Shape".to_string(),
            ItemKind::Generator(g) => format!("Generator  -  {}", registry::get(&g.kind).map(|d| d.name).unwrap_or(&g.kind)),
            ItemKind::Adjustment => "Adjustment layer".to_string(),
        };
        ui.label(egui::RichText::new(format!("{what}  -  {}", track.name)).font(style::small()).color(style::dim(ui)));
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Start").font(style::small()).color(style::dim(ui)));
            ui.label(egui::RichText::new(item.start.timecode(rate)).font(style::mono()));
            ui.add_space(8.0);
            ui.label(egui::RichText::new("Duration").font(style::small()).color(style::dim(ui)));
            ui.label(egui::RichText::new(item.duration.timecode(rate)).font(style::mono()));
        });
        if n_sel > 1 {
            ui.label(egui::RichText::new(format!("{n_sel} items selected; showing the first.")).font(style::small()).color(style::WARN));
        }
        if track.locked {
            ui.label(egui::RichText::new("Track is locked: unlock it to edit.").font(style::small()).color(style::WARN));
        }
        if let Some(sp) = item.speed() {
            row(ui, "Speed", |ui| {
                let w = ui.available_width() - 80.0;
                let (_, nv) = ValueSlider::new(sp.rate * 100.0, 1.0, 10000.0).soft(Some((10.0, 400.0))).step(1.0).unit("%").width(w).show(ui, Id::unique(("speed", item.id)));
                if let Some(v) = edit::on_release(ui, Id::unique(("speed_rel", item.id)), nv) {
                    self.item_acts.push(Act::Speed(item.id, v / 100.0, sp.reverse));
                }
                let mut rev = sp.reverse;
                if ui.checkbox(&mut rev, egui::RichText::new("Reverse").font(style::small())).changed() {
                    self.item_acts.push(Act::Speed(item.id, sp.rate.max(0.01), rev));
                }
            });
        }
        if let Some(e) = crate::gaps::audio_clip::inspector_ui(ui, track, item, rate) {
            self.fade_edit = Some(e);
        }
        style::rule(ui);
        self.creative.item_ui(ui, cx, item);

        match &item.kind {
            ItemKind::Title(t) => self.title_ui(ui, cx, s, item.id, t),
            ItemKind::Shape(sh) => self.shape_ui(ui, s, item.id, sh),
            ItemKind::Generator(g) => {
                if let Some(d) = registry::get(&g.kind) {
                    let (open, _) = style::section(ui, Id::unique(("gen", item.id)), d.name, true, |_| {});
                    if open {
                        let rc = RowCtx { owner: Owner::Generator(item.id), kind: d.id, local: Some(local), item_start: item.start, rate, frame_size: [s.settings.width, s.settings.height] };
                        for pd in &d.params {
                            if let Some(p) = g.params.get(pd.name) {
                                param_ui::param_row(ui, &rc, pd, p, &mut self.acts);
                            }
                        }
                    }
                }
            }
            _ => {}
        }

        // Effect stack.
        let n_intrinsic = item.effects.iter().take_while(|e| registry::get(&e.kind).map(|d| d.category == Category::Intrinsic).unwrap_or(false)).count();
        for (i, e) in item.effects.iter().enumerate() {
            self.effect_ui(ui, cx, s, item, e, i, n_intrinsic, local);
        }

        ui.add_space(4.0);
        let want = if track.kind == TrackKind::Video { EffectKind::Video } else { EffectKind::Audio };
        let plus = crate::icons::image(ui.ctx(), "add", style::dim(ui));
        ui.menu_image_text_button(plus, egui::RichText::new("Add Effect").font(style::small()), |ui| {
            ui.set_min_width(220.0);
            let r = ui.add(egui::TextEdit::singleline(&mut self.add_search).hint_text("Search effects").font(style::small()).desired_width(210.0));
            r.request_focus();
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                let mut last_cat = None;
                for d in registry::of_kind(want).filter(|d| d.category != Category::Intrinsic) {
                    if !self.add_search.is_empty() && !style::contains_ci(d.name, &self.add_search) && !style::contains_ci(d.description, &self.add_search) {
                        continue;
                    }
                    if last_cat != Some(d.category) {
                        last_cat = Some(d.category);
                        ui.label(egui::RichText::new(format!("{:?}", d.category)).font(style::small()).color(style::dim(ui)));
                    }
                    if ui.button(egui::RichText::new(d.name).font(style::small())).on_hover_text(d.description).clicked() {
                        self.item_acts.push(Act::AddEffect(item.id, d.id));
                        self.add_search.clear();
                        ui.close();
                    }
                }
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn effect_ui(&mut self, ui: &mut Ui, cx: &AppCtx, s: &Sequence, item: &Item, e: &EffectInstance, index: usize, n_intrinsic: usize, local: Time) {
        let id = Id::unique(("fx", item.id, e.id));
        let d = registry::get(&e.kind);
        let intrinsic = d.map(|d| d.category == Category::Intrinsic).unwrap_or(false);
        let title = d.map(|d| d.name).unwrap_or(e.kind.as_str());
        let mut acts = Vec::new();
        let (open, hdr) = style::section(ui, id, title, true, |ui| {
            if !intrinsic && style::icon_button(ui, Icon::Trash, false, "Remove effect").clicked() {
                acts.push(Act::RemoveEffect(item.id, e.id));
            }
            if style::icon_button(ui, Icon::Reset, false, "Reset every parameter").clicked() {
                acts.push(Act::ResetEffect(item.id, e.id));
            }
            if style::icon_button(ui, Icon::Fx, e.enabled, if e.enabled { "Bypass effect" } else { "Turn effect on" }).clicked() {
                acts.push(Act::EffectEnabled(item.id, e.id, !e.enabled));
            }
            if !intrinsic {
                let drag_id = id.with("grip");
                ui.dnd_drag_source(drag_id, ReorderDrag { item: item.id, effect: e.id }, |ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(12.0, 16.0), egui::Sense::hover());
                    style::paint_icon(ui.painter(), r, Icon::Grip, style::dim(ui));
                })
                .response
                .on_hover_text("Drag to reorder");
            }
        });
        self.item_acts.extend(acts);
        if let Some(drag) = hdr.dnd_hover_payload::<ReorderDrag>() {
            if drag.item == item.id && drag.effect != e.id {
                let y = hdr.rect.top();
                ui.painter().hline(hdr.rect.x_range(), y, egui::Stroke::new(2.0, style::ACCENT));
            }
        }
        if let Some(drag) = hdr.dnd_release_payload::<ReorderDrag>() {
            if drag.item == item.id && drag.effect != e.id {
                self.item_acts.push(Act::MoveEffect(item.id, drag.effect, index.max(n_intrinsic)));
            }
        }
        if !open {
            return;
        }
        self.creative.effect_ui(ui, cx, item, e);
        let Some(d) = d else {
            ui.label(egui::RichText::new(format!("{} isn't in this build of Razor; it's kept but not drawn.", e.kind)).font(style::small()).color(style::WARN));
            return;
        };
        if !e.enabled {
            ui.label(egui::RichText::new("Bypassed").font(style::small()).color(style::dim(ui)));
        }
        let rc = RowCtx { owner: Owner::Effect { item: item.id, effect: e.id }, kind: d.id, local: Some(local), item_start: item.start, rate: s.settings.rate, frame_size: [s.settings.width, s.settings.height] };
        let curves: Vec<&'static ParamDescriptor> = d.params.iter().filter(|p| p.hint == Hint::Curve).collect();
        for pd in &d.params {
            if pd.hint == Hint::Curve && curves.len() > 1 {
                continue;
            }
            let fallback;
            let p = match e.params.get(pd.name) {
                Some(p) => p,
                None => {
                    fallback = Param::new(pd.default.clone());
                    &fallback
                }
            };
            param_ui::param_row(ui, &rc, pd, p, &mut self.acts);
        }
        if curves.len() > 1 {
            self.curve_tabs(ui, &rc, e, &curves);
        }
        ui.add_space(2.0);
    }

    /// Several curves on one effect (master, red, green, blue): tabs over one editor.
    fn curve_tabs(&mut self, ui: &mut Ui, rc: &RowCtx, e: &EffectInstance, curves: &[&'static ParamDescriptor]) {
        let cur = *self.curve_tab.entry(e.id).or_insert(curves[0].name);
        let pd = curves.iter().find(|c| c.name == cur).copied().unwrap_or(curves[0]);
        ui.horizontal(|ui| {
            ui.add_space(style::ICON + 4.0);
            for c in curves {
                let on = c.name == pd.name;
                let txt = egui::RichText::new(c.label).font(style::small()).color(if on { param_ui::curve_color(c.name) } else { style::dim(ui) });
                if ui.selectable_label(on, txt).clicked() {
                    self.curve_tab.insert(e.id, c.name);
                }
            }
        });
        let fallback;
        let p = match e.params.get(pd.name) {
            Some(p) => p,
            None => {
                fallback = Param::new(pd.default.clone());
                &fallback
            }
        };
        let local = rc.local.unwrap_or(Time::ZERO);
        let Value::Curve(c) = p.eval(local) else { return };
        let neutral = match &pd.default {
            Value::Curve(dc) => curve::Neutral::of(dc),
            _ => curve::Neutral::Diagonal,
        };
        let id = Id::unique(("insp_curve", e.id, pd.name));
        ui.horizontal(|ui| {
            ui.add_space(style::ICON + 4.0);
            let w = (ui.available_width() - 8.0).clamp(120.0, 360.0);
            let (_, nc) = curve::curve_editor(ui, id.with("ed"), &c, vec2(w, (w * 0.62).min(220.0)), param_ui::curve_color(pd.name), neutral);
            let to = nc.map(|n| param_ui::with_value(p, rc.local, Value::Curve(n), rc.rate));
            let ch = edit::track(ui, id, p, to);
            if !ch.is_none() {
                self.acts.push(ParamAction::Set { owner: rc.owner, name: pd.name.to_string(), change: ch, label: format!("Change {}", pd.label) });
            }
        });
    }

    fn title_ui(&mut self, ui: &mut Ui, cx: &AppCtx, s: &Sequence, item: ItemId, t: &Title) {
        let (open, _) = style::section(ui, Id::unique(("title", item)), "Text", true, |_| {});
        if !open {
            return;
        }
        let mut text = t.text.clone();
        let r = ui.add(egui::TextEdit::multiline(&mut text).font(egui::FontId::proportional(13.0)).desired_rows(3).desired_width(ui.available_width()));
        let new = r.changed().then(|| Title { text: text.clone(), ..t.clone() });
        let ch = edit::track_with(ui, r.id, t, new, r.has_focus());
        if !ch.is_none() {
            self.item_acts.push(Act::Title(item, ch, "Edit title text"));
        }

        let fonts: &[String] = cx.panels.hooks.fonts.as_ref().map(|f| f.families()).unwrap_or(&[]);
        let sid = Id::unique(("title_style", item));
        let mut new: Option<Title> = None;
        if let Some(st) = text_style_ui(ui, sid, &t.style, fonts) {
            new = Some(Title { style: st, ..t.clone() });
        }
        row(ui, "Saved Styles", |ui| {
            // From the right: Save, the name, then the list in what's left (never past the edge).
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if style::button(ui, "Save").clicked() && !self.style_name.trim().is_empty() {
                    self.item_acts.push(Act::SaveStyle(t.style.clone(), std::mem::take(&mut self.style_name)));
                }
                ui.add(egui::TextEdit::singleline(&mut self.style_name).hint_text("Style name").font(style::small()).desired_width((ui.available_width() * 0.5).max(60.0)));
                egui::ComboBox::from_id_salt(sid.with("saved")).width(ui.available_width()).selected_text(egui::RichText::new("Apply...").font(style::small())).show_ui(ui, |ui| {
                    if cx.project.title_styles.is_empty() {
                        ui.label(egui::RichText::new("No saved styles yet").font(style::small()).color(style::dim(ui)));
                    }
                    for (name, st) in &cx.project.title_styles {
                        if ui.selectable_label(false, name.as_str()).clicked() {
                            new = Some(Title { style: st.clone(), ..t.clone() });
                        }
                    }
                });
            });
        });
        let frame = [s.settings.width as f64, s.settings.height as f64];
        row(ui, "Position", |ui| {
            let w = (ui.available_width() - 6.0) / 2.0;
            if let (_, Some(x)) = ValueSlider::new(t.position[0], -1.0, 2.0).soft(Some((0.0, 1.0))).step(1.0 / frame[0]).scale(frame[0]).unit("px").decimals(0).width(w).show(ui, sid.with("px")) {
                new = Some(Title { position: [x, t.position[1]], ..new.clone().unwrap_or_else(|| t.clone()) });
            }
            if let (_, Some(y)) = ValueSlider::new(t.position[1], -1.0, 2.0).soft(Some((0.0, 1.0))).step(1.0 / frame[1]).scale(frame[1]).unit("px").decimals(0).width(w).show(ui, sid.with("py")) {
                new = Some(Title { position: [t.position[0], y], ..new.clone().unwrap_or_else(|| t.clone()) });
            }
        });
        row(ui, "Wrap Width", |ui| {
            if let (_, Some(v)) = ValueSlider::new(t.max_width * 100.0, 5.0, 100.0).step(1.0).unit("%").show(ui, sid.with("mw")) {
                new = Some(Title { max_width: v / 100.0, ..new.clone().unwrap_or_else(|| t.clone()) });
            }
        });
        let anims = [
            TextAnim::None,
            TextAnim::Fade,
            TextAnim::SlideUp,
            TextAnim::SlideDown,
            TextAnim::SlideLeft,
            TextAnim::SlideRight,
            TextAnim::Pop,
            TextAnim::Typewriter,
            TextAnim::WordByWord,
        ];
        let anim_name = |a: TextAnim| style::pretty(&format!("{a:?}").chars().fold(String::new(), |mut s, c| {
            if c.is_uppercase() && !s.is_empty() {
                s.push('_');
            }
            s.push(c.to_ascii_lowercase());
            s
        }));
        for (label, cur, is_in) in [("Animate In", t.anim_in, true), ("Animate Out", t.anim_out, false)] {
            row(ui, label, |ui| {
                egui::ComboBox::from_id_salt(sid.with(label)).width(ui.available_width() - 4.0).selected_text(egui::RichText::new(anim_name(cur)).font(style::small())).show_ui(ui, |ui| {
                    for a in anims {
                        if ui.selectable_label(a == cur, anim_name(a)).clicked() && a != cur {
                            let mut n = new.clone().unwrap_or_else(|| t.clone());
                            if is_in { n.anim_in = a } else { n.anim_out = a }
                            new = Some(n);
                        }
                    }
                });
            });
        }
        row(ui, "Anim Length", |ui| {
            if let (_, Some(v)) = ValueSlider::new(t.anim_duration.secs() * 1000.0, 0.0, 10000.0).soft(Some((0.0, 2000.0))).step(10.0).unit("ms").show(ui, sid.with("ad")) {
                new = Some(Title { anim_duration: Time::from_millis(v.round() as i64), ..new.clone().unwrap_or_else(|| t.clone()) });
            }
        });
        let ch = edit::track(ui, sid, t, new);
        if !ch.is_none() {
            self.item_acts.push(Act::Title(item, ch, "Change title style"));
        }
        style::rule(ui);
    }

    fn shape_ui(&mut self, ui: &mut Ui, s: &Sequence, item: ItemId, sh: &Shape) {
        let (open, _) = style::section(ui, Id::unique(("shape", item)), "Shape", true, |_| {});
        if !open {
            return;
        }
        let id = Id::unique(("shape_ui", item));
        let mut new: Option<Shape> = None;
        let put = |new: &mut Option<Shape>, f: &dyn Fn(&mut Shape)| {
            let mut n = new.clone().unwrap_or_else(|| sh.clone());
            f(&mut n);
            *new = Some(n);
        };
        row(ui, "Kind", |ui| {
            let kinds = [("Rectangle", ShapeKind::Rect { corner_radius: 0.0 }), ("Ellipse", ShapeKind::Ellipse), ("Line", ShapeKind::Line)];
            for (name, k) in kinds {
                let on = std::mem::discriminant(&k) == std::mem::discriminant(&sh.kind);
                if ui.selectable_label(on, egui::RichText::new(name).font(style::small())).clicked() && !on {
                    put(&mut new, &|n| n.kind = k.clone());
                }
            }
        });
        if let ShapeKind::Rect { corner_radius } = sh.kind {
            row(ui, "Corner Radius", |ui| {
                if let (_, Some(v)) = ValueSlider::new(corner_radius, 0.0, 2000.0).soft(Some((0.0, 200.0))).step(1.0).unit("px").show(ui, id.with("cr")) {
                    put(&mut new, &|n| n.kind = ShapeKind::Rect { corner_radius: v });
                }
            });
        }
        let frame = [s.settings.width as f64, s.settings.height as f64];
        for (label, a, b) in [("Position", 0usize, 1usize), ("Size", 2, 3)] {
            row(ui, label, |ui| {
                let w = (ui.available_width() - 6.0) / 2.0;
                for (k, scale) in [(a, frame[0]), (b, frame[1])] {
                    if let (_, Some(v)) = ValueSlider::new(sh.rect[k], -2.0, 3.0).soft(Some((0.0, 1.0))).step(1.0 / scale).scale(scale).unit("px").decimals(0).width(w).show(ui, id.with(("r", k))) {
                        put(&mut new, &|n| n.rect[k] = v);
                    }
                }
            });
        }
        row(ui, "Fill", |ui| {
            let mut on = sh.fill.is_some();
            if ui.checkbox(&mut on, "").changed() {
                put(&mut new, &|n| n.fill = on.then_some(Rgba::WHITE));
            }
            if let Some(c) = sh.fill {
                if let Some(nc) = color_button(ui, c) {
                    put(&mut new, &|n| n.fill = Some(nc));
                }
            }
        });
        row(ui, "Stroke", |ui| {
            let mut on = sh.stroke.is_some();
            if ui.checkbox(&mut on, "").changed() {
                put(&mut new, &|n| n.stroke = on.then_some((Rgba::WHITE, 4.0)));
            }
            if let Some((c, w)) = sh.stroke {
                if let Some(nc) = color_button(ui, c) {
                    put(&mut new, &|n| n.stroke = Some((nc, w)));
                }
                if let (_, Some(v)) = ValueSlider::new(w, 0.0, 200.0).soft(Some((0.0, 40.0))).step(0.5).unit("px").show(ui, id.with("sw")) {
                    put(&mut new, &|n| n.stroke = Some((c, v)));
                }
            }
        });
        let ch = edit::track(ui, id, sh, new);
        if !ch.is_none() {
            self.item_acts.push(Act::Shape(item, ch));
        }
        style::rule(ui);
    }

    fn transition_ui(&mut self, ui: &mut Ui, cx: &AppCtx, s: &Sequence, track: &Track, x: &Transition) {
        let rate = s.settings.rate;
        let d = registry::get(&x.kind);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(d.map(|d| d.name).unwrap_or(&x.kind)).font(egui::FontId::proportional(13.0)).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if style::icon_button(ui, Icon::Trash, false, "Remove transition").clicked() {
                    self.item_acts.push(Act::RemoveTransition(x.id));
                }
            });
        });
        ui.label(egui::RichText::new(format!("Transition on {} at {}", track.name, x.at.timecode(rate))).font(style::small()).color(style::dim(ui)));
        style::rule(ui);
        let want = d.map(|d| d.kind).unwrap_or(EffectKind::Transition);
        row(ui, "Kind", |ui| {
            egui::ComboBox::from_id_salt(("xkind", x.id)).width(ui.available_width() - 4.0).selected_text(egui::RichText::new(d.map(|d| d.name).unwrap_or(&x.kind)).font(style::small())).show_ui(ui, |ui| {
                for o in registry::of_kind(want) {
                    if ui.selectable_label(o.id == x.kind, o.name).on_hover_text(o.description).clicked() && o.id != x.kind {
                        self.item_acts.push(Act::TransitionKind(x.id, o.id));
                    }
                }
            });
        });
        row(ui, "Duration", |ui| {
            let id = Id::unique(("xdur", x.id));
            let (_, nt) = timecode::timecode_field(ui, id, x.duration, rate, 92.0);
            let frames = x.duration.frame_round(rate) as f64;
            let (_, nf) = ValueSlider::new(frames, 1.0, 100000.0).soft(Some((1.0, 120.0))).step(1.0).unit("fr").show(ui, id.with("frames"));
            let new = nt.or(nf.map(|f| Time::from_frames(f.round() as i64, rate))).map(|t| t.max(rate.frame_duration()));
            let ch = edit::track(ui, id, &x.duration, new);
            if !ch.is_none() {
                self.item_acts.push(Act::TransitionDuration(x.id, ch));
            }
        });
        row(ui, "Alignment", |ui| {
            for (a, name) in [(TransitionAlign::EndAtCut, "End at Cut"), (TransitionAlign::Center, "Center"), (TransitionAlign::StartAtCut, "Start at Cut")] {
                if ui.selectable_label(x.align == a, egui::RichText::new(name).font(style::small())).clicked() && x.align != a {
                    self.item_acts.push(Act::TransitionAlign(x.id, a));
                }
            }
        });
        if let Some(d) = d {
            if !d.params.is_empty() {
                style::rule(ui);
            }
            let rc = RowCtx { owner: Owner::Transition(x.id), kind: d.id, local: None, item_start: Time::ZERO, rate, frame_size: [s.settings.width, s.settings.height] };
            for pd in &d.params {
                if let Some(p) = x.params.get(pd.name) {
                    param_ui::param_row(ui, &rc, pd, p, &mut self.acts);
                }
            }
        }
        let _ = (cx, ROW_H);
    }

    fn apply(&mut self, ctx: &egui::Context, cx: &mut AppCtx) {
        param_ui::apply_actions(cx, ctx, &mut self.acts, &mut self.browse);
        let seq = cx.seq;
        for a in std::mem::take(&mut self.item_acts) {
            match a {
                Act::Rename(id, ch) => edit::apply(cx, "Rename", ch, |p, n| p.update_item(seq, id, |it| it.name = n)),
                Act::Enabled(id, on) => {
                    cx.edit(if on { "Enable" } else { "Disable" }, |p| p.update_item(seq, id, |it| it.enabled = on));
                }
                Act::Speed(id, rate, rev) => {
                    cx.edit("Speed", |p| p.set_speed(seq, id, rate, rev, false));
                }
                Act::EffectEnabled(id, e, on) => {
                    cx.edit(if on { "Turn effect on" } else { "Bypass effect" }, |p| p.set_effect_enabled(seq, id, e, on));
                }
                Act::RemoveEffect(id, e) => {
                    cx.edit("Remove effect", |p| p.remove_effect(seq, id, e));
                    if cx.panels.param_focus.as_ref().map(|f| f.effect == e).unwrap_or(false) {
                        cx.panels.param_focus = None;
                    }
                }
                Act::ResetEffect(id, e) => {
                    cx.edit("Reset effect", |p| {
                        let s = p.seq(seq)?;
                        let fx = s.item(id).and_then(|it| it.effects.iter().find(|x| x.id == e)).ok_or_else(|| EditError::NotFound(e.to_string()))?;
                        let d = registry::get(&fx.kind).ok_or_else(|| EditError::NotFound(fx.kind.clone()))?;
                        for (name, param) in d.defaults() {
                            p.set_param_full(seq, id, e, &name, param)?;
                        }
                        Ok(())
                    });
                }
                Act::MoveEffect(id, e, to) => {
                    cx.edit("Reorder effects", |p| p.move_effect(seq, id, e, to));
                }
                Act::AddEffect(id, kind) => {
                    let name = registry::get(kind).map(|d| d.name).unwrap_or(kind);
                    cx.edit(&format!("Add {name}"), |p| p.add_effect(seq, id, kind, None));
                }
                Act::Title(id, ch, label) => edit::apply(cx, label, ch, |p, t| p.update_item(seq, id, |it| it.kind = ItemKind::Title(t))),
                Act::Shape(id, ch) => edit::apply(cx, "Change shape", ch, |p, s| p.update_item(seq, id, |it| it.kind = ItemKind::Shape(s))),
                Act::SaveStyle(st, name) => {
                    cx.edit("Save title style", |p| {
                        p.save_title_style(&name, st);
                        Ok(())
                    });
                }
                Act::TransitionDuration(id, ch) => edit::apply(cx, "Transition duration", ch, |p, d| p.set_transition(seq, id, Some(d), None, None)),
                Act::TransitionAlign(id, a) => {
                    cx.edit("Transition alignment", |p| p.set_transition(seq, id, None, Some(a), None));
                }
                Act::TransitionKind(id, k) => {
                    cx.edit("Change transition", |p| p.set_transition(seq, id, None, None, Some(k)));
                }
                Act::RemoveTransition(id) => {
                    if cx.edit("Remove transition", |p| p.remove_transition(seq, id)).is_some() {
                        cx.selection.transition = None;
                    }
                }
            }
        }
    }
}
