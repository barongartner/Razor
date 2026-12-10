//! Color page panels. They grade the selected video clip (or, with nothing selected, the top
//! clip under the playhead) through the color effects in the registry:
//! - Wheels: every Wheel param (lift, gamma, gain, offset, split-tone tints) with its
//!   `<name>_luma` slider, side by side.
//! - Curves: every curve param (RGB, hue vs X) as tabs over one big editor.
//! - Color: the rest (basic correction, creative looks, qualifier, LUT with a LUT folder
//!   browser, vignette and so on), plus copy and paste of a whole grade.
//! - Scopes: waveform, parade, vectorscope and histogram from the `ScopeSource` hook.

use super::edit::{self, Change};
use super::param_ui::{self, Browse, Owner, ParamAction, RowCtx};
use super::style::{self, Icon};
use super::widgets::{ValueSlider, curve, wheel};
use super::{dialogs, hooks};
use crate::ctx::AppCtx;
use crate::panel::Panel;
use eframe::egui::{self, Id, Ui, vec2};
use razor_core::registry::{self, Category, EffectDescriptor, EffectKind, Hint};
use razor_core::*;
use razor_color::auto::Reference;
use std::path::PathBuf;

/// What Match Color can match to: the other video clips on the timeline (as graded now) and
/// stills in the project (frame grabs, photos).
fn references(cx: &AppCtx, s: &Sequence, current: ItemId) -> Vec<(Reference, String)> {
    let mut v: Vec<(Reference, String)> = Vec::new();
    let mut clips: Vec<&Item> = s.video_tracks.iter().flat_map(|t| t.items.iter()).filter(|i| i.id != current && matches!(i.kind, ItemKind::Media { .. })).collect();
    clips.sort_by_key(|i| i.start);
    for it in clips {
        let t = it.start.secs();
        v.push((Reference::Item { item: it.id, at: None }, format!("{}  {}:{:04.1}", it.name, (t / 60.0) as u32, t % 60.0)));
    }
    for m in cx.project.media.iter().filter(|m| m.info.kind == MediaKind::Image && !m.offline) {
        v.push((Reference::Media { media: m.id, at: Time::ZERO }, format!("Still: {}", m.name)));
    }
    v
}

/// The clip the color page grades.
pub fn graded_item<'a>(s: &'a Sequence, cx: &AppCtx) -> Option<&'a Item> {
    let selected = cx.selection.items.iter().filter_map(|id| s.item(*id)).find(|it| s.track_of(it.id).map(|t| t.kind == TrackKind::Video).unwrap_or(false));
    selected.or_else(|| {
        s.video_tracks.iter().rev().filter(|t| !t.hidden).find_map(|t| t.item_at(cx.playhead).map(|i| &t.items[i])).filter(|it| matches!(it.kind, ItemKind::Media { .. } | ItemKind::Nested { .. } | ItemKind::Multicam { .. } | ItemKind::Adjustment))
    })
}

fn color_effects() -> impl Iterator<Item = &'static EffectDescriptor> {
    registry::of_kind(EffectKind::Video).filter(|d| d.category == Category::Color)
}

fn has_hint(d: &EffectDescriptor, h: Hint) -> bool {
    d.params.iter().any(|p| p.hint == h)
}

/// Params a wheel pairs with: `<wheel>_luma`.
fn luma_of<'a>(d: &'a EffectDescriptor, wheel: &str) -> Option<&'a registry::ParamDescriptor> {
    d.params.iter().find(|p| p.name.len() == wheel.len() + 5 && p.name.starts_with(wheel) && p.name.ends_with("_luma"))
}

fn row_ctx<'a>(s: &Sequence, item: &Item, e: &'a EffectInstance, playhead: Time) -> RowCtx<'a> {
    RowCtx {
        owner: Owner::Effect { item: item.id, effect: e.id },
        kind: &e.kind,
        local: Some((playhead - item.start).clamp(Time::ZERO, item.duration)),
        item_start: item.start,
        rate: s.settings.rate,
        frame_size: [s.settings.width, s.settings.height],
    }
}

fn param_of<'a>(e: &'a EffectInstance, pd: &registry::ParamDescriptor, fallback: &'a mut Option<Param>) -> &'a Param {
    match e.params.get(pd.name) {
        Some(p) => p,
        None => fallback.insert(Param::new(pd.default.clone())),
    }
}

/// Effects whose params come from measuring frames. Added bare they change nothing, so they
/// get no "+" button: the Auto Color and Match Color buttons at the top of the Color panel
/// measure the clip and write Basic Correction (and a filled-in Match Color when a match
/// needs it).
const MEASURED: [&str; 2] = ["razor.color.auto", "razor.color.match"];

/// "Add <effect>" buttons for color effects with `hint` params that aren't on the clip yet.
fn add_buttons(ui: &mut Ui, item: &Item, want: impl Fn(&EffectDescriptor) -> bool, out: &mut Vec<(ItemId, &'static str)>) {
    let missing: Vec<&'static EffectDescriptor> = color_effects().filter(|d| want(d) && item.effect(d.id).is_none()).collect();
    if missing.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for d in missing {
            if MEASURED.contains(&d.id) {
                continue;
            }
            if style::glyph_button(ui, "add", d.name).on_hover_text(format!("Add {}: {}", d.name, d.description)).clicked() {
                out.push((item.id, d.id));
            }
        }
    });
}

fn apply_adds(cx: &mut AppCtx, adds: &mut Vec<(ItemId, &'static str)>) {
    let seq = cx.seq;
    for (item, kind) in adds.drain(..) {
        let name = registry::get(kind).map(|d| d.name).unwrap_or(kind);
        cx.edit(&format!("Add {name}"), |p| p.add_effect(seq, item, kind, None).map(|_| ()));
    }
}

/// Add the looks effect already set to the picked look (one undo step), so the first click on
/// a look shows it instead of adding the effect at "None".
fn add_looks(cx: &mut AppCtx, adds: &mut Vec<(ItemId, &'static str, String)>) {
    let seq = cx.seq;
    for (item, kind, look) in adds.drain(..) {
        cx.edit(&format!("Look: {}", style::pretty(&look)), |p| {
            let e = p.add_effect(seq, item, kind, None)?;
            p.set_param(seq, item, e, "look", Value::Choice(look.clone()), None)
        });
    }
}

/// Selected clips a look can go on: pictures on video tracks (media, nested, multicam,
/// adjustment layers), not titles, shapes or generators.
fn lookable_selection(s: &Sequence, cx: &AppCtx) -> Vec<ItemId> {
    cx.selection
        .items
        .iter()
        .filter_map(|id| s.item(*id))
        .filter(|it| s.track_of(it.id).map(|t| t.kind == TrackKind::Video).unwrap_or(false))
        .filter(|it| matches!(it.kind, ItemKind::Media { .. } | ItemKind::Nested { .. } | ItemKind::Multicam { .. } | ItemKind::Adjustment))
        .map(|it| it.id)
        .collect()
}

/// Put `look` on every clip in `items`: set it where the looks effect is already on, add the
/// effect set to it elsewhere. One undo step.
fn set_look(cx: &mut AppCtx, items: &[ItemId], kind: &'static str, look: &str) {
    let seq = cx.seq;
    let label = format!("Look: {} ({} clips)", style::pretty(look), items.len());
    cx.edit(&label, |p| {
        for &item in items {
            let existing = p.seq(seq)?.item(item).and_then(|it| it.effect(kind)).map(|e| e.id);
            let e = match existing {
                Some(e) => e,
                None => p.add_effect(seq, item, kind, None)?,
            };
            p.set_param(seq, item, e, "look", Value::Choice(look.to_string()), None)?;
        }
        Ok(())
    });
}

fn no_clip(ui: &mut Ui) {
    style::empty_note(ui, "No clip to grade", "Select a video clip, or park the playhead over one.");
}

// ---------------------------------------------------------------------------------------------

#[derive(Default)]
pub struct ColorWheels {
    acts: Vec<ParamAction>,
    adds: Vec<(ItemId, &'static str)>,
    bypass: Vec<(ItemId, EffectId, bool)>,
    browse: Option<Browse>,
}

impl Panel for ColorWheels {
    fn title(&self) -> &str {
        "Wheels"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.draw(ui, cx));
        param_ui::apply_actions(cx, ui.ctx(), &mut self.acts, &mut self.browse);
        apply_adds(cx, &mut self.adds);
        let seq = cx.seq;
        for (item, e, on) in self.bypass.drain(..) {
            cx.edit(if on { "Turn effect on" } else { "Bypass effect" }, |p| p.set_effect_enabled(seq, item, e, on));
        }
    }
}

impl ColorWheels {
    fn draw(&mut self, ui: &mut Ui, cx: &AppCtx) {
        let Some(s) = cx.project.sequence(cx.seq) else { return };
        let Some(item) = graded_item(s, cx) else { return no_clip(ui) };
        if color_effects().all(|d| !has_hint(d, Hint::Wheel)) {
            style::empty_note(ui, "No wheel effects", "This build has no color effect with wheels registered.");
            return;
        }
        let mut any = false;
        for e in &item.effects {
            let Some(d) = registry::get(&e.kind).filter(|d| d.category == Category::Color && has_hint(d, Hint::Wheel)) else { continue };
            any = true;
            let rc = row_ctx(s, item, e, cx.playhead);
            let (open, _) = style::section(ui, Id::unique(("wheels", e.id)), d.name, true, |ui| {
                if style::icon_button(ui, Icon::Fx, e.enabled, if e.enabled { "Bypass" } else { "Turn on" }).clicked() {
                    self.bypass.push((item.id, e.id, !e.enabled));
                }
            });
            if !open {
                continue;
            }
            let wheels: Vec<&registry::ParamDescriptor> = d.params.iter().filter(|p| p.hint == Hint::Wheel).collect();
            let n = wheels.len().max(1) as f32;
            let gap = 10.0;
            let col_w = ((ui.available_width() - gap * (n - 1.0)) / n).clamp(90.0, 190.0);
            let dia = (col_w - 10.0).clamp(70.0, 150.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for wd in &wheels {
                    let mut fb = None;
                    let p = param_of(e, wd, &mut fb).clone();
                    let luma = luma_of(d, wd.name);
                    let mut lfb = None;
                    let lp = luma.map(|l| param_of(e, l, &mut lfb).clone());
                    ui.allocate_ui_with_layout(vec2(col_w, dia + 70.0), egui::Layout::top_down(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(wd.label).font(style::small()).strong());
                            let v = p.eval(rc.local.unwrap()).as_vec2();
                            if v != [0.0, 0.0] || lp.as_ref().map(|l| l.eval(rc.local.unwrap()).f() != 0.0).unwrap_or(false) {
                                if style::icon_button(ui, Icon::Reset, false, "Reset wheel").clicked() {
                                    self.acts.push(ParamAction::Set { owner: rc.owner, name: wd.name.to_string(), change: Change::Commit { from: p.clone(), to: param_ui::with_value(&p, rc.local, wd.default.clone(), rc.rate) }, label: format!("Reset {}", wd.label) });
                                    if let (Some(l), Some(lp)) = (luma, &lp) {
                                        self.acts.push(ParamAction::Set { owner: rc.owner, name: l.name.to_string(), change: Change::Commit { from: lp.clone(), to: param_ui::with_value(lp, rc.local, l.default.clone(), rc.rate) }, label: format!("Reset {}", l.label) });
                                    }
                                }
                            }
                        });
                        let id = Id::unique(("wheel", e.id, wd.name));
                        let cur = p.eval(rc.local.unwrap()).as_vec2();
                        let lim = wd.max.abs().max(wd.min.abs()).min(1.0);
                        let (_, nv) = wheel::color_wheel(ui, id.with("w"), cur, lim, dia);
                        let to = nv.map(|v| param_ui::with_value(&p, rc.local, Value::Vec2(v), rc.rate));
                        let ch = edit::track(ui, id, &p, to);
                        if !ch.is_none() {
                            self.acts.push(ParamAction::Set { owner: rc.owner, name: wd.name.to_string(), change: ch, label: format!("Change {}", wd.label) });
                        }
                        ui.label(egui::RichText::new(format!("{:+.2}  {:+.2}", cur[0], cur[1])).font(egui::FontId::monospace(9.5)).color(style::dim(ui)));
                        if let (Some(l), Some(lp)) = (luma, &lp) {
                            let lid = Id::unique(("wheel_luma", e.id, l.name));
                            let v = lp.eval(rc.local.unwrap()).f();
                            let (_, nv) = ValueSlider::new(v, l.min, l.max).soft(l.soft).step(if l.step >= 0.01 { 0.001 } else { l.step }).unit(l.unit).width(col_w - 8.0).decimals(3).show(ui, lid.with("s"));
                            let to = nv.map(|x| param_ui::with_value(lp, rc.local, Value::Float(x), rc.rate));
                            let ch = edit::track(ui, lid, lp, to);
                            if !ch.is_none() {
                                self.acts.push(ParamAction::Set { owner: rc.owner, name: l.name.to_string(), change: ch, label: format!("Change {}", l.label) });
                            }
                        }
                    });
                }
            });
            // The rest of a wheels effect (its saturation) lives here too; effects that are mostly
            // other controls (Creative) show those on the Color panel instead.
            let rest: Vec<&registry::ParamDescriptor> = d.params.iter().filter(|p| p.hint != Hint::Wheel && !wheels.iter().any(|w| luma_of(d, w.name).map(|l| l.name == p.name).unwrap_or(false))).collect();
            if rest.len() > 2 {
                ui.label(egui::RichText::new(format!("{} more controls on the Color panel", rest.len())).font(style::small()).color(style::dim(ui)));
                ui.add_space(4.0);
                continue;
            }
            for pd in rest {
                let mut fb = None;
                let p = param_of(e, pd, &mut fb);
                param_ui::param_row(ui, &rc, pd, p, &mut self.acts);
            }
            ui.add_space(4.0);
        }
        if !any {
            ui.label(egui::RichText::new("No wheels on this clip yet.").font(style::small()).color(style::dim(ui)));
        }
        add_buttons(ui, item, |d| has_hint(d, Hint::Wheel), &mut self.adds);
    }
}

// ---------------------------------------------------------------------------------------------

#[derive(Default)]
pub struct ColorCurves {
    tab: Option<(EffectId, &'static str)>,
    acts: Vec<ParamAction>,
    adds: Vec<(ItemId, &'static str)>,
    browse: Option<Browse>,
}

impl Panel for ColorCurves {
    fn title(&self) -> &str {
        "Curves"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        self.draw(ui, cx);
        param_ui::apply_actions(cx, ui.ctx(), &mut self.acts, &mut self.browse);
        apply_adds(cx, &mut self.adds);
    }
}

impl ColorCurves {
    fn draw(&mut self, ui: &mut Ui, cx: &AppCtx) {
        let Some(s) = cx.project.sequence(cx.seq) else { return };
        let Some(item) = graded_item(s, cx) else { return no_clip(ui) };
        // Every curve param on the clip, in stack order.
        let tabs: Vec<(&EffectInstance, &'static EffectDescriptor, &'static registry::ParamDescriptor)> = item
            .effects
            .iter()
            .filter_map(|e| registry::get(&e.kind).filter(|d| d.category == Category::Color).map(|d| (e, d)))
            .flat_map(|(e, d)| d.params.iter().filter(|p| p.hint == Hint::Curve).map(move |p| (e, d, p)))
            .collect();
        style::toolbar(ui, |ui| {
            if tabs.is_empty() {
                ui.label(egui::RichText::new("No curves on this clip yet.").font(style::small()).color(style::dim(ui)));
            }
            let mut last_fx = None;
            for (e, _d, p) in &tabs {
                if last_fx.is_some() && last_fx != Some(e.id) {
                    ui.separator();
                }
                last_fx = Some(e.id);
                let on = self.tab == Some((e.id, p.name));
                let col = param_ui::curve_color(p.name);
                let txt = egui::RichText::new(p.label).font(style::small()).color(if on { col } else { style::dim(ui) });
                if ui.selectable_label(on, txt).on_hover_text(p.help).clicked() {
                    self.tab = Some((e.id, p.name));
                }
            }
        });
        if !tabs.iter().any(|(e, _, p)| self.tab == Some((e.id, p.name))) {
            self.tab = tabs.first().map(|(e, _, p)| (e.id, p.name));
        }
        if let Some((e, _d, pd)) = tabs.iter().find(|(e, _, p)| self.tab == Some((e.id, p.name))) {
            let rc = row_ctx(s, item, e, cx.playhead);
            let mut fb = None;
            let p = param_of(e, pd, &mut fb).clone();
            let Value::Curve(c) = p.eval(rc.local.unwrap()) else { return };
            let neutral = match &pd.default {
                Value::Curve(dc) => curve::Neutral::of(dc),
                _ => curve::Neutral::Diagonal,
            };
            let foot = 24.0;
            let avail = ui.available_size() - vec2(0.0, foot);
            let side = avail.x.min(avail.y * 1.6).max(120.0);
            let size = vec2(side, (side / 1.6).min(avail.y).max(90.0));
            let id = Id::unique(("curves", e.id, pd.name));
            let (_, nc) = ui.vertical_centered(|ui| curve::curve_editor(ui, id.with("ed"), &c, size, param_ui::curve_color(pd.name), neutral)).inner;
            let to = nc.map(|n| param_ui::with_value(&p, rc.local, Value::Curve(n), rc.rate));
            let ch = edit::track(ui, id, &p, to);
            if !ch.is_none() {
                self.acts.push(ParamAction::Set { owner: rc.owner, name: pd.name.to_string(), change: ch, label: format!("Change {}", pd.label) });
            }
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("{} points", c.points.len())).font(style::small()).color(style::dim(ui)));
                if Value::Curve(c.clone()) != pd.default && style::button(ui, "Reset curve").clicked() {
                    self.acts.push(ParamAction::Set { owner: rc.owner, name: pd.name.to_string(), change: Change::Commit { from: p.clone(), to: param_ui::with_value(&p, rc.local, pd.default.clone(), rc.rate) }, label: format!("Reset {}", pd.label) });
                }
                ui.label(egui::RichText::new(pd.help).font(style::small()).color(style::dim(ui)));
            });
        }
        add_buttons(ui, item, |d| has_hint(d, Hint::Curve), &mut self.adds);
    }
}

// ---------------------------------------------------------------------------------------------

pub struct ColorTools {
    acts: Vec<ParamAction>,
    adds: Vec<(ItemId, &'static str)>,
    /// A look picked on a clip without the looks effect: add it set to that look.
    look_adds: Vec<(ItemId, &'static str, String)>,
    /// A look picked with several clips selected: every one of them gets it (one undo step).
    look_many: Option<(Vec<ItemId>, &'static str, String)>,
    browse: Option<Browse>,
    lut_dir: PathBuf,
    luts: Option<Vec<PathBuf>>,
    pick_dir: Option<dialogs::Pending<Option<PathBuf>>>,
    clipboard: Vec<EffectInstance>,
    paste: bool,
    copy: bool,
    /// What Match Color matches to.
    match_ref: Option<Reference>,
    grade_req: Option<GradeReq>,
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum GradeReq {
    Auto,
    Match(Reference),
    MatchAll,
}

impl Default for ColorTools {
    fn default() -> Self {
        ColorTools {
            acts: Vec::new(),
            adds: Vec::new(),
            look_adds: Vec::new(),
            look_many: None,
            browse: None,
            lut_dir: crate::shell::paths::root().join("LUTs"),
            luts: None,
            pick_dir: None,
            clipboard: Vec::new(),
            paste: false,
            copy: false,
            match_ref: None,
            grade_req: None,
        }
    }
}

/// .cube and .3dl files in a folder, sorted by name.
pub fn scan_luts(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().and_then(|x| x.to_str()).map(|x| x.eq_ignore_ascii_case("cube") || x.eq_ignore_ascii_case("3dl")).unwrap_or(false))
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    v
}

/// Replace the color effects on `targets` with copies of `grade` (fresh ids, same values).
pub fn paste_grade(p: &mut Project, seq: SequenceId, grade: &[EffectInstance], targets: &[ItemId]) -> EditResult<()> {
    for &t in targets {
        let old: Vec<EffectId> = p
            .seq(seq)?
            .item(t)
            .ok_or_else(|| EditError::NotFound(t.to_string()))?
            .effects
            .iter()
            .filter(|e| registry::get(&e.kind).map(|d| d.category == Category::Color).unwrap_or(false))
            .map(|e| e.id)
            .collect();
        for e in old {
            p.remove_effect(seq, t, e)?;
        }
        for g in grade {
            let id = p.add_effect(seq, t, &g.kind, None)?;
            for (name, param) in &g.params {
                p.set_param_full(seq, t, id, name, param.clone())?;
            }
            if !g.enabled {
                p.set_effect_enabled(seq, t, id, false)?;
            }
        }
    }
    Ok(())
}

impl Panel for ColorTools {
    fn title(&self) -> &str {
        "Color"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        if let Some(pd) = &self.pick_dir {
            if let Some(res) = pd.poll() {
                self.pick_dir = None;
                if let Some(d) = res {
                    self.lut_dir = d;
                    self.luts = None;
                }
            }
        }
        if self.luts.is_none() {
            self.luts = Some(scan_luts(&self.lut_dir));
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.draw(ui, cx));
        param_ui::apply_actions(cx, ui.ctx(), &mut self.acts, &mut self.browse);
        apply_adds(cx, &mut self.adds);
        add_looks(cx, &mut self.look_adds);
        if let Some((items, kind, look)) = self.look_many.take() {
            set_look(cx, &items, kind, &look);
        }
        match self.grade_req.take() {
            Some(GradeReq::Auto) => {
                crate::gaps::grade::auto_color(cx);
            }
            Some(GradeReq::Match(r)) => {
                crate::gaps::grade::match_color(cx, r);
            }
            Some(GradeReq::MatchAll) => {
                crate::gaps::grade::match_all(cx);
            }
            None => {}
        }
        let seq = cx.seq;
        if std::mem::take(&mut self.copy) {
            if let Some(it) = cx.project.sequence(seq).and_then(|s| graded_item(s, cx)) {
                self.clipboard = it.effects.iter().filter(|e| registry::get(&e.kind).map(|d| d.category == Category::Color).unwrap_or(false)).cloned().collect();
                cx.commands.push(crate::ctx::Command::Status(format!("Copied a grade of {} effects", self.clipboard.len())));
            }
        }
        if std::mem::take(&mut self.paste) {
            let s = cx.sequence();
            let mut targets: Vec<ItemId> = cx.selection.items.iter().copied().filter(|i| s.track_of(*i).map(|t| t.kind == TrackKind::Video).unwrap_or(false)).collect();
            if targets.is_empty() {
                targets.extend(graded_item(s, cx).map(|i| i.id));
            }
            let grade = self.clipboard.clone();
            cx.edit("Paste grade", |p| paste_grade(p, seq, &grade, &targets));
        }
    }
}

impl ColorTools {
    fn draw(&mut self, ui: &mut Ui, cx: &AppCtx) {
        let Some(s) = cx.project.sequence(cx.seq) else { return };
        let Some(item) = graded_item(s, cx) else { return no_clip(ui) };
        style::toolbar(ui, |ui| {
            ui.label(egui::RichText::new(&item.name).font(style::small()).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(!self.clipboard.is_empty(), |ui| {
                    if style::button(ui, "Paste Grade").on_hover_text("Replace the color effects on the selected clips with the copied grade").clicked() {
                        self.paste = true;
                    }
                });
                if style::button(ui, "Copy Grade").clicked() {
                    self.copy = true;
                }
            });
        });
        self.auto_row(ui, cx, s, item);
        // Looks: one click sets the look choice of the effect that has one.
        if let Some(ld) = color_effects().find(|d| d.params.iter().any(|p| p.name == "look" && p.hint == Hint::Choice)) {
            let pd = ld.param_desc("look").unwrap();
            let cur = item.effect(ld.id).and_then(|e| e.params.get("look")).map(|p| p.value.as_str().to_string()).unwrap_or_default();
            ui.label(egui::RichText::new("LOOKS").font(egui::FontId::proportional(9.5)).color(style::dim(ui)));
            ui.horizontal_wrapped(|ui| {
                for c in pd.choices {
                    let on = cur == *c;
                    let many = lookable_selection(s, cx);
                    let tip = if many.len() > 1 { format!("Apply to the {} selected clips", many.len()) } else { format!("Apply to {}", item.name) };
                    if ui.selectable_label(on, egui::RichText::new(style::pretty(c)).font(style::small())).on_hover_text(tip).clicked() && (!on || many.len() > 1) {
                        if many.len() > 1 {
                            self.look_many = Some((many, ld.id, c.to_string()));
                            continue;
                        }
                        match item.effect(ld.id) {
                            Some(e) => {
                                let p = e.params.get("look").cloned().unwrap_or_else(|| Param::new(pd.default.clone()));
                                let to = param_ui::with_value(&p, None, Value::Choice(c.to_string()), s.settings.rate);
                                self.acts.push(ParamAction::Set { owner: Owner::Effect { item: item.id, effect: e.id }, name: "look".into(), change: Change::Commit { from: p, to }, label: format!("Look: {}", style::pretty(c)) });
                            }
                            None => self.look_adds.push((item.id, ld.id, c.to_string())),
                        }
                    }
                }
            });
            style::rule(ui);
        }
        for e in &item.effects {
            let Some(d) = registry::get(&e.kind).filter(|d| d.category == Category::Color) else { continue };
            let rest: Vec<&registry::ParamDescriptor> = d
                .params
                .iter()
                .filter(|p| p.hint != Hint::Wheel && p.hint != Hint::Curve && !d.params.iter().any(|w| w.hint == Hint::Wheel && luma_of(d, w.name).map(|l| l.name == p.name).unwrap_or(false)))
                .collect();
            if rest.is_empty() || (has_hint(d, Hint::Wheel) && rest.len() <= 2) {
                continue;
            }
            let rc = row_ctx(s, item, e, cx.playhead);
            let (open, _) = style::section(ui, Id::unique(("ctools", e.id)), d.name, true, |_| {});
            if !open {
                continue;
            }
            for pd in rest {
                let mut fb = None;
                let p = param_of(e, pd, &mut fb);
                param_ui::param_row(ui, &rc, pd, p, &mut self.acts);
                if pd.hint == Hint::File {
                    self.lut_library(ui, &rc, pd, p);
                }
            }
            ui.add_space(3.0);
        }
        add_buttons(ui, item, |d| !has_hint(d, Hint::Wheel) && !d.params.iter().all(|p| p.hint == Hint::Curve), &mut self.adds);
    }

    /// Auto Color, Match Color (with its reference) and Match All, then what the last one did.
    fn auto_row(&mut self, ui: &mut Ui, cx: &AppCtx, s: &Sequence, item: &Item) {
        let busy = cx.panels.hooks.grader.as_ref().and_then(|g| g.progress());
        let connected = cx.panels.hooks.grader.is_some();
        ui.label(egui::RichText::new("AUTO").font(egui::FontId::proportional(9.5)).color(style::dim(ui)));
        let n = crate::gaps::grade::targets(cx).len();
        ui.add_enabled_ui(busy.is_none() && connected, |ui| {
            ui.horizontal_wrapped(|ui| {
                let label = if n > 1 { format!("Auto Color ({n} clips)") } else { "Auto Color".to_string() };
                if style::button(ui, &label)
                    .on_hover_text("Measure frames across the clip and set its Basic Correction: white balance, exposure, contrast, black and white points, saturation. One undo step; every value stays editable below.")
                    .clicked()
                {
                    self.grade_req = Some(GradeReq::Auto);
                }
                if style::button(ui, "Match All to This")
                    .on_hover_text("Use this clip as the reference and match every other video clip in the sequence to it (Basic Correction on each, one undo step).")
                    .clicked()
                {
                    self.grade_req = Some(GradeReq::MatchAll);
                }
            });
            ui.horizontal(|ui| {
                let refs = references(cx, s, item.id);
                if self.match_ref.map(|r| !refs.iter().any(|(x, _)| *x == r)).unwrap_or(false) {
                    self.match_ref = None;
                }
                let shown = self.match_ref.and_then(|r| refs.iter().find(|(x, _)| *x == r)).map(|(_, l)| l.clone()).unwrap_or_else(|| "Pick a reference".into());
                egui::ComboBox::from_id_salt("razor-match-ref").width(ui.available_width() - 70.0).selected_text(egui::RichText::new(shown).font(style::small())).show_ui(ui, |ui| {
                    for (r, l) in &refs {
                        ui.selectable_value(&mut self.match_ref, Some(*r), egui::RichText::new(l).font(style::small()));
                    }
                });
                ui.add_enabled_ui(self.match_ref.is_some(), |ui| {
                    if style::button(ui, "Match").on_hover_text("Match the selected clips (or this one) to the reference: brightness spread and color balance, written as Basic Correction.").clicked() {
                        if let Some(r) = self.match_ref {
                            self.grade_req = Some(GradeReq::Match(r));
                        }
                    }
                });
            });
        });
        let note = busy.or_else(|| (!connected).then(|| "Auto Color needs the GPU (not connected)".to_string())).or_else(|| cx.panels.grade_note.clone());
        if let Some(n) = note {
            ui.label(egui::RichText::new(n).font(style::small()).color(style::dim(ui)));
        }
        style::rule(ui);
    }

    fn lut_library(&mut self, ui: &mut Ui, rc: &RowCtx, pd: &registry::ParamDescriptor, p: &Param) {
        ui.horizontal(|ui| {
            ui.add_space(style::ICON + 4.0);
            ui.label(egui::RichText::new(format!("Library: {}", self.lut_dir.display())).font(style::small()).color(style::dim(ui)));
            if style::button(ui, "Folder").clicked() && self.pick_dir.is_none() {
                self.pick_dir = Some(dialogs::pick_folder(ui.ctx(), "LUT folder"));
            }
            if style::button(ui, "Refresh").clicked() {
                self.luts = None;
            }
        });
        let luts = self.luts.as_deref().unwrap_or(&[]);
        if luts.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(style::ICON + 4.0);
                ui.label(egui::RichText::new("No .cube files in this folder.").font(style::small()).color(style::dim(ui)));
            });
            return;
        }
        let cur = p.value.as_str();
        egui::ScrollArea::vertical().id_salt(("luts", rc.owner)).max_height(120.0).show(ui, |ui| {
            for l in luts {
                let path = l.to_string_lossy();
                let on = cur == path;
                let name = l.file_stem().map(|n| n.to_string_lossy()).unwrap_or_default();
                ui.horizontal(|ui| {
                    ui.add_space(style::ICON + 4.0);
                    if ui.selectable_label(on, egui::RichText::new(name.as_ref()).font(style::small())).clicked() && !on {
                        let to = param_ui::with_value(p, None, Value::Path(path.into_owned()), rc.rate);
                        self.acts.push(ParamAction::Set { owner: rc.owner, name: pd.name.to_string(), change: Change::Commit { from: p.clone(), to }, label: "Choose LUT".into() });
                    }
                });
            }
        });
    }
}

// ---------------------------------------------------------------------------------------------

pub struct Scopes {
    kind: hooks::ScopeKind,
}

impl Default for Scopes {
    fn default() -> Self {
        Scopes { kind: hooks::ScopeKind::Waveform }
    }
}

impl Panel for Scopes {
    fn title(&self) -> &str {
        "Scopes"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        style::toolbar(ui, |ui| {
            for k in hooks::ScopeKind::ALL {
                if ui.selectable_label(self.kind == k, egui::RichText::new(k.name()).font(style::small())).clicked() {
                    self.kind = k;
                }
            }
        });
        let rect = ui.available_rect_before_wrap();
        ui.allocate_rect(rect, egui::Sense::hover());
        ui.painter().rect_filled(rect, 0.0, egui::Color32::from_gray(8));
        let Some(src) = cx.panels.hooks.scopes.as_ref() else {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)));
            style::empty_note(&mut child, "Scopes not connected", "The scope renderer isn't hooked up in this build.");
            return;
        };
        let ppp = ui.ctx().pixels_per_point();
        let size = [(rect.width() * ppp) as u32, (rect.height() * ppp) as u32];
        match src.scope(self.kind, size) {
            hooks::Picture::Ready { texture, size } => {
                let aspect = size[0] as f32 / size[1].max(1) as f32;
                let fit = if aspect > rect.width() / rect.height() { vec2(rect.width(), rect.width() / aspect) } else { vec2(rect.height() * aspect, rect.height()) };
                let r = egui::Rect::from_center_size(rect.center(), fit);
                ui.painter().image(texture, r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
            }
            hooks::Picture::Pending => {
                ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "Waiting for a frame...", style::small(), style::dim(ui));
            }
            hooks::Picture::Unavailable => {
                ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "No frame under the playhead", style::small(), style::dim(ui));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_look_click_sets_the_look() {
        let mut cx = AppCtx::new(Project::new("t"));
        let seq = cx.seq;
        let v1 = cx.sequence().video_tracks[0].id;
        let g = cx.project.new_effect("razor.gen.solid").unwrap();
        let it = Item {
            id: cx.project.alloc(),
            name: "x".into(),
            start: Time::ZERO,
            duration: Time::from_secs(2.0),
            kind: ItemKind::Generator(g),
            effects: cx.project.intrinsic_effects(true, false),
            enabled: true,
            link: None,
            group: None,
            label: Label::None,
            markers: vec![],
        };
        let id = cx.edit("a", |p| p.place_item(seq, v1, it, ops::PlaceMode::Overwrite)).unwrap();
        let ld = color_effects().find(|d| d.params.iter().any(|p| p.name == "look" && p.hint == Hint::Choice)).unwrap();
        let look = ld.param_desc("look").unwrap().choices.iter().find(|c| **c != "none").unwrap().to_string();
        add_looks(&mut cx, &mut vec![(id, ld.id, look.clone())]);
        let e = cx.sequence().item(id).unwrap().effect(ld.id).unwrap();
        assert_eq!(e.params.get("look").map(|p| p.value.as_str().to_string()), Some(look));
        assert_eq!(cx.history.undo_labels().count(), 2, "adding the look is one undo step");
    }

    #[test]
    fn a_look_goes_on_every_selected_clip_in_one_step() {
        let mut cx = AppCtx::new(Project::new("t"));
        let seq = cx.seq;
        let v1 = cx.sequence().video_tracks[0].id;
        let mut ids = vec![];
        for at in [0.0, 2.0, 4.0] {
            let g = cx.project.new_effect("razor.gen.solid").unwrap();
            let it = Item { id: cx.project.alloc(), name: "x".into(), start: Time::from_secs(at), duration: Time::from_secs(2.0), kind: ItemKind::Generator(g), effects: cx.project.intrinsic_effects(true, false), enabled: true, link: None, group: None, label: Label::None, markers: vec![] };
            ids.push(cx.edit("a", |p| p.place_item(seq, v1, it, ops::PlaceMode::Overwrite)).unwrap());
        }
        let ld = color_effects().find(|d| d.params.iter().any(|p| p.name == "look" && p.hint == Hint::Choice)).unwrap();
        let looks: Vec<String> = ld.param_desc("look").unwrap().choices.iter().filter(|c| **c != "none").map(|c| c.to_string()).collect();
        // The first clip already has a different look; the others have none.
        add_looks(&mut cx, &mut vec![(ids[0], ld.id, looks[1].clone())]);
        let before = cx.history.undo_labels().count();
        set_look(&mut cx, &ids, ld.id, &looks[0]);
        assert_eq!(cx.history.undo_labels().count(), before + 1);
        for id in &ids {
            let it = cx.sequence().item(*id).unwrap();
            assert_eq!(it.effects.iter().filter(|e| e.kind == ld.id).count(), 1);
            assert_eq!(it.effect(ld.id).unwrap().params.get("look").map(|p| p.value.as_str().to_string()), Some(looks[0].clone()));
        }
    }

    #[test]
    fn grade_copies_with_fresh_ids() {
        let mut cx = AppCtx::new(Project::new("t"));
        let seq = cx.seq;
        let v1 = cx.sequence().video_tracks[0].id;
        let mk = |p: &Project, at: f64| {
            let g = p.new_effect("razor.gen.solid").unwrap();
            Item {
                id: p.alloc(),
                name: "x".into(),
                start: Time::from_secs(at),
                duration: Time::from_secs(2.0),
                kind: ItemKind::Generator(g),
                effects: p.intrinsic_effects(true, false),
                enabled: true,
                link: None,
                group: None,
                label: Label::None,
                markers: vec![],
            }
        };
        let a = mk(&cx.project, 0.0);
        let b = mk(&cx.project, 2.0);
        let (a, b) = (cx.edit("a", |p| p.place_item(seq, v1, a, ops::PlaceMode::Overwrite)).unwrap(), cx.edit("b", |p| p.place_item(seq, v1, b, ops::PlaceMode::Overwrite)).unwrap());
        let e = cx.edit("fx", |p| p.add_effect(seq, a, "razor.color.basic", None)).unwrap();
        cx.edit("set", |p| p.set_param_full(seq, a, e, "contrast", Param::new(Value::Float(25.0)))).unwrap();
        let grade: Vec<EffectInstance> = cx.sequence().item(a).unwrap().effects.iter().filter(|x| x.kind == "razor.color.basic").cloned().collect();
        cx.edit("paste", |p| paste_grade(p, seq, &grade, &[b])).unwrap();
        let bi = cx.sequence().item(b).unwrap();
        let pasted = bi.effect("razor.color.basic").unwrap();
        assert_ne!(pasted.id, e);
        assert_eq!(pasted.get("contrast", Time::ZERO), Some(Value::Float(25.0)));
        // Pasting again replaces instead of stacking.
        cx.edit("paste", |p| paste_grade(p, seq, &grade, &[b])).unwrap();
        assert_eq!(cx.sequence().item(b).unwrap().effects.iter().filter(|x| x.kind == "razor.color.basic").count(), 1);
    }

    #[test]
    fn scans_cube_files_only() {
        let dir = std::env::temp_dir().join(format!("razor_luts_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["b.cube", "A.CUBE", "notes.txt"] {
            std::fs::write(dir.join(n), "x").unwrap();
        }
        let got: Vec<String> = scan_luts(&dir).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(got, vec!["A.CUBE", "b.cube"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
