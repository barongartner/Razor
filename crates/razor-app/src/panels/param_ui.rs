//! One parameter row, built from its registry descriptor: stopwatch, label, the control for
//! its hint (slider, dial, position, color, wheel, curve, choice, toggle, file, text), keyframe
//! navigation and reset. Shared by the Inspector and the Color page panels.
//!
//! Rows never edit the project while it's borrowed for drawing: they push `ParamAction`s and
//! the panel applies them after the pass (`apply_actions`).

use super::edit::{self, Change};
use super::style::{self, Icon, LABEL_W, ROW_H};
use super::widgets::{ValueSlider, curve, dial, text_style::color_button, wheel};
use super::{ParamRef, dialogs};
use crate::ctx::{AppCtx, Command};
use eframe::egui::{self, Id, Sense, Ui, pos2, vec2};
use razor_core::registry::{Hint, ParamDescriptor};
use razor_core::*;

/// Where a parameter lives.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Owner {
    Effect { item: ItemId, effect: EffectId },
    Transition(TransitionId),
    Generator(ItemId),
}

/// What a row needs to know about its surroundings.
#[derive(Copy, Clone, Debug)]
pub struct RowCtx<'a> {
    pub owner: Owner,
    /// Registry id of the effect / transition / generator.
    pub kind: &'a str,
    /// Item-local playhead; None where keyframes aren't offered (transitions).
    pub local: Option<Time>,
    pub item_start: Time,
    pub rate: Rate,
    pub frame_size: [u32; 2],
}

pub enum ParamAction {
    Set { owner: Owner, name: String, change: Change<Param>, label: String },
    Seek(Time),
    Focus(ParamRef),
    Browse { owner: Owner, name: String, title: String },
}

/// Keyframe of `p` sitting on `local` (within half a frame).
pub fn key_at(p: &Param, local: Time, rate: Rate) -> Option<usize> {
    let half = Time(rate.frame_duration().0 / 2);
    p.keys.iter().position(|k| (k.t - local).abs() <= half)
}

pub fn prev_key(p: &Param, local: Time, rate: Rate) -> Option<Time> {
    let half = Time(rate.frame_duration().0 / 2);
    p.keys.iter().rev().find(|k| k.t < local - half).map(|k| k.t)
}

pub fn next_key(p: &Param, local: Time, rate: Rate) -> Option<Time> {
    let half = Time(rate.frame_duration().0 / 2);
    p.keys.iter().find(|k| k.t > local + half).map(|k| k.t)
}

/// Stopwatch: animated params go static (keeping the value under the playhead), static
/// params get their first keyframe at the playhead.
pub fn toggle_animation(p: &Param, local: Time) -> Param {
    if p.animated() {
        Param::new(p.eval(local))
    } else {
        let mut n = p.clone();
        n.set_key(local, p.value.clone(), Interp::Linear);
        n
    }
}

/// Diamond button: remove the key under the playhead, or add one holding the current value.
pub fn toggle_key(p: &Param, local: Time, rate: Rate) -> Param {
    let mut n = p.clone();
    match key_at(p, local, rate) {
        Some(i) => {
            if n.keys.len() == 1 {
                n.value = n.keys[0].v.clone();
            }
            n.keys.remove(i);
        }
        None => {
            let v = p.eval(local);
            n.set_key(local, v, Interp::Linear);
        }
    }
    n
}

/// Value edited at the playhead: keyframes when animated, the static value when not.
pub fn with_value(p: &Param, local: Option<Time>, v: Value, rate: Rate) -> Param {
    let mut n = p.clone();
    match local {
        Some(t) if p.animated() => {
            let t = key_at(p, t, rate).map(|i| p.keys[i].t).unwrap_or(t);
            let interp = p.keys.iter().find(|k| k.t == t).map(|k| k.interp).unwrap_or_default();
            n.set_key(t, v, interp);
        }
        _ => n.value = v,
    }
    n
}

struct ControlOut {
    value: Option<Value>,
    /// Text fields: the gesture lasts while focused (one undo step per edit, not per key).
    text_focus: Option<bool>,
    browse: bool,
}

/// Draw one row and push what the user did.
pub fn param_row(ui: &mut Ui, rc: &RowCtx, d: &ParamDescriptor, p: &Param, acts: &mut Vec<ParamAction>) {
    let id = Id::unique(("param", rc.owner, d.name));
    let keyable = d.keyframable && rc.local.is_some();
    let local = rc.local.unwrap_or(Time::ZERO);
    let shown = if rc.local.is_some() { p.eval(local) } else { p.value.clone() };
    let tall = matches!(d.hint, Hint::Curve | Hint::Wheel);
    let set = |acts: &mut Vec<ParamAction>, change: Change<Param>| {
        if !change.is_none() {
            acts.push(ParamAction::Set { owner: rc.owner, name: d.name.to_string(), change, label: format!("Change {}", d.label) });
        }
    };

    ui.horizontal(|ui| {
        ui.set_min_height(ROW_H);
        ui.spacing_mut().item_spacing.x = 3.0;
        // Stopwatch.
        if keyable {
            let c = if p.animated() { style::KEY } else { style::dim(ui) };
            if style::tinted_icon_button(ui, Icon::Stopwatch, c, if p.animated() { "Stop animating (keeps the value at the playhead)" } else { "Animate: add a keyframe at the playhead" }).clicked() {
                set(acts, Change::Commit { from: p.clone(), to: toggle_animation(p, local) });
            }
        } else {
            ui.add_space(style::ICON + 2.0);
        }
        // Label (click focuses the keyframe editor).
        let (lr, lresp) = ui.allocate_exact_size(vec2(LABEL_W - style::ICON - 5.0, ROW_H), Sense::click());
        let lc = if lresp.hovered() { style::text(ui) } else { style::dim(ui) };
        // One line: a long label ("Transparent Background") is cut short with an ellipsis
        // instead of wrapping into a second line the row has no room for.
        let mut job = egui::text::LayoutJob::simple_singleline(d.label.to_string(), style::small(), lc);
        job.wrap = egui::text::TextWrapping { max_width: lr.width(), max_rows: 1, break_anywhere: true, overflow_character: Some('\u{2026}') };
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        let elided = galley.elided;
        ui.painter().with_clip_rect(lr).galley(pos2(lr.left(), lr.center().y - galley.size().y / 2.0), galley, lc);
        let lresp = match (d.help.is_empty(), elided) {
            (true, false) => lresp,
            (true, true) => lresp.on_hover_text(d.label),
            (false, false) => lresp.on_hover_text(d.help),
            (false, true) => lresp.on_hover_text(format!("{}: {}", d.label, d.help)),
        };
        if lresp.clicked() {
            if let Owner::Effect { item, effect } = rc.owner {
                acts.push(ParamAction::Focus(ParamRef { item, effect, param: d.name.to_string() }));
            }
        }

        // Trailing buttons take fixed room; the control gets the rest.
        let trailing = if keyable { 4.0 * (style::ICON + 5.0) } else { style::ICON + 5.0 };
        let ctl_w = (ui.available_width() - trailing).max(60.0);
        let out = if tall {
            ui.add_space(ctl_w);
            ControlOut { value: None, text_focus: None, browse: false }
        } else {
            ui.allocate_ui_with_layout(vec2(ctl_w, ROW_H), egui::Layout::left_to_right(egui::Align::Center), |ui| control(ui, id, rc, d, &shown)).inner
        };
        if let Some(v) = out.value {
            let to = with_value(p, rc.local, v, rc.rate);
            let active = out.text_focus.unwrap_or_else(|| ui.input(|i| i.pointer.any_down()));
            set(acts, edit::track_with(ui, id, p, Some(to), active));
        } else {
            let active = out.text_focus.unwrap_or_else(|| ui.input(|i| i.pointer.any_down()));
            if !tall {
                set(acts, edit::track_with(ui, id, p, None, active));
            }
        }
        if out.browse {
            acts.push(ParamAction::Browse { owner: rc.owner, name: d.name.to_string(), title: format!("Choose {}", d.label) });
        }

        if keyable {
            let pk = prev_key(p, local, rc.rate);
            let nk = next_key(p, local, rc.rate);
            ui.add_enabled_ui(pk.is_some(), |ui| {
                if style::icon_button(ui, Icon::Prev, false, "Previous keyframe").clicked() {
                    acts.push(ParamAction::Seek(rc.item_start + pk.unwrap()));
                }
            });
            let on = key_at(p, local, rc.rate).is_some();
            let kc = if on { style::KEY } else { style::dim(ui) };
            if style::tinted_icon_button(ui, if on { Icon::Key } else { Icon::KeyHollow }, kc, if on { "Remove keyframe" } else { "Add keyframe" }).clicked() {
                set(acts, Change::Commit { from: p.clone(), to: toggle_key(p, local, rc.rate) });
            }
            ui.add_enabled_ui(nk.is_some(), |ui| {
                if style::icon_button(ui, Icon::Next, false, "Next keyframe").clicked() {
                    acts.push(ParamAction::Seek(rc.item_start + nk.unwrap()));
                }
            });
        }
        let is_default = shown == d.default;
        ui.add_enabled_ui(!is_default, |ui| {
            if style::icon_button(ui, Icon::Reset, false, "Reset").clicked() {
                set(acts, Change::Commit { from: p.clone(), to: with_value(p, rc.local, d.default.clone(), rc.rate) });
            }
        });
    });

    // Tall controls get their own line under the label.
    if tall {
        ui.horizontal(|ui| {
            ui.add_space(style::ICON + 4.0);
            let out = match (&shown, d.hint) {
                (Value::Curve(c), _) => {
                    let w = (ui.available_width() - 8.0).clamp(120.0, 360.0);
                    let col = curve_color(d.name);
                    let neutral = match &d.default {
                        Value::Curve(dc) => curve::Neutral::of(dc),
                        _ => curve::Neutral::Diagonal,
                    };
                    curve::curve_editor(ui, id.with("curve"), c, vec2(w, (w * 0.62).min(220.0)), col, neutral).1.map(Value::Curve)
                }
                (Value::Vec2(v), _) => {
                    let lim = d.max.abs().max(d.min.abs()).min(1.0);
                    let r = wheel::color_wheel(ui, id.with("wheel"), *v, lim, 84.0).1.map(Value::Vec2);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(format!("{:+.3}\n{:+.3}", v[0], v[1])).font(style::mono()).color(style::dim(ui)));
                    });
                    r
                }
                _ => None,
            };
            let to = out.map(|v| with_value(p, rc.local, v, rc.rate));
            set(acts, edit::track(ui, id, p, to));
        });
    }
}

/// Color a curve by what it controls.
pub fn curve_color(name: &str) -> egui::Color32 {
    let n = name.to_ascii_lowercase();
    if n.contains("red") || n == "r" {
        egui::Color32::from_rgb(232, 86, 86)
    } else if n.contains("green") || n == "g" {
        egui::Color32::from_rgb(96, 200, 110)
    } else if n.contains("blue") || n == "b" {
        egui::Color32::from_rgb(90, 140, 240)
    } else {
        egui::Color32::from_gray(220)
    }
}

fn control(ui: &mut Ui, id: Id, rc: &RowCtx, d: &ParamDescriptor, v: &Value) -> ControlOut {
    let mut out = ControlOut { value: None, text_focus: None, browse: false };
    let soft = d.soft.or(if d.min < d.max { Some((d.min, d.max)) } else { None });
    match v {
        Value::Float(x) => {
            if d.hint == Hint::Angle {
                if let (_, Some(n)) = dial::angle_dial(ui, id.with("dial"), *x, ROW_H - 2.0) {
                    out.value = Some(Value::Float(n.clamp(d.min, d.max)));
                }
            }
            let unit = if d.hint == Hint::Time { "s" } else { d.unit };
            if let (_, Some(n)) = ValueSlider::new(*x, d.min, d.max).soft(soft).step(d.step).unit(unit).show(ui, id.with("v")) {
                out.value = Some(Value::Float(n));
            }
        }
        Value::Int(x) => {
            if let (_, Some(n)) = ValueSlider::new(*x as f64, d.min, d.max).soft(soft).step(d.step.max(1.0)).unit(d.unit).show(ui, id.with("v")) {
                out.value = Some(Value::Int(n.round() as i64));
            }
        }
        Value::Bool(b) => {
            let mut b = *b;
            if ui.checkbox(&mut b, "").changed() {
                out.value = Some(Value::Bool(b));
            }
        }
        Value::Choice(s) => {
            egui::ComboBox::from_id_salt(id.with("choice")).width(ui.available_width() - 4.0).selected_text(egui::RichText::new(style::pretty(s)).font(style::small())).show_ui(ui, |ui| {
                for c in d.choices {
                    if ui.selectable_label(s == c, style::pretty(c)).clicked() && s != c {
                        out.value = Some(Value::Choice(c.to_string()));
                    }
                }
            });
        }
        Value::Color(c) => {
            if let Some(n) = color_button(ui, *c) {
                out.value = Some(Value::Color(n));
            }
            ui.label(egui::RichText::new(c.to_hex()).font(style::mono()).color(style::dim(ui)));
        }
        Value::Vec2(xy) => {
            let w = ((ui.available_width() - 6.0) / 2.0).max(40.0);
            let (sx, sy, unit, soft) = if d.hint == Hint::Position {
                (rc.frame_size[0] as f64, rc.frame_size[1] as f64, "px", Some((0.0, 1.0)))
            } else {
                (1.0, 1.0, d.unit, soft)
            };
            let step_x = if d.hint == Hint::Position { 1.0 / sx } else { d.step };
            let step_y = if d.hint == Hint::Position { 1.0 / sy } else { d.step };
            if let (_, Some(n)) = ValueSlider::new(xy[0], d.min, d.max).soft(soft).step(step_x).scale(sx).unit(unit).width(w).decimals(if d.hint == Hint::Position { 0 } else { 3 }).show(ui, id.with("x")) {
                out.value = Some(Value::Vec2([n, xy[1]]));
            }
            if let (_, Some(n)) = ValueSlider::new(xy[1], d.min, d.max).soft(soft).step(step_y).scale(sy).unit(unit).width(w).decimals(if d.hint == Hint::Position { 0 } else { 3 }).show(ui, id.with("y")) {
                out.value = Some(Value::Vec2([xy[0], n]));
            }
        }
        Value::Text(s) => {
            let mut t = s.clone();
            let r = ui.add(egui::TextEdit::singleline(&mut t).font(style::small()).desired_width(ui.available_width() - 4.0));
            if r.changed() {
                out.value = Some(Value::Text(t));
            }
            out.text_focus = Some(r.has_focus());
        }
        Value::Path(path) => {
            let name = std::path::Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(if path.is_empty() { "None" } else { path });
            if style::button(ui, "Browse").clicked() {
                out.browse = true;
            }
            if !path.is_empty() && style::icon_button(ui, Icon::Close, false, "Clear").clicked() {
                out.value = Some(Value::Path(String::new()));
            }
            ui.label(egui::RichText::new(name).font(style::small())).on_hover_text(path.as_str());
        }
        Value::Points(pts) => {
            ui.label(egui::RichText::new(format!("{} points (edit on the program monitor)", pts.len())).font(style::small()).color(style::dim(ui)));
        }
        Value::Curve(_) => {}
    }
    out
}

/// File extensions a file param accepts, by its name.
pub fn file_exts(kind: &str, name: &str) -> &'static [&'static str] {
    let n = name.to_ascii_lowercase();
    if n.contains("lut") || kind.contains("lut") {
        &["cube", "3dl"]
    } else if n.contains("image") || n.contains("logo") {
        &["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff"]
    } else {
        &[]
    }
}

/// A param file dialog in flight.
pub struct Browse {
    pub owner: Owner,
    pub name: String,
    pub pending: dialogs::Pending<Option<std::path::PathBuf>>,
}

/// Write a whole param to wherever it lives.
pub fn put_param(p: &mut Project, seq: SequenceId, owner: Owner, name: &str, param: Param) -> EditResult<()> {
    match owner {
        Owner::Effect { item, effect } => p.set_param_full(seq, item, effect, name, param),
        Owner::Transition(id) => p.set_transition_param(seq, id, name, param),
        Owner::Generator(item) => p.set_generator_param(seq, item, name, param),
    }
}

/// Read a param from wherever it lives.
pub fn get_param<'a>(s: &'a Sequence, owner: Owner, name: &str) -> Option<&'a Param> {
    match owner {
        Owner::Effect { item, effect } => s.item(item)?.effects.iter().find(|e| e.id == effect)?.params.get(name),
        Owner::Transition(id) => s.tracks().flat_map(|t| t.transitions.iter()).find(|x| x.id == id)?.params.get(name),
        Owner::Generator(item) => match &s.item(item)?.kind {
            ItemKind::Generator(g) => g.params.get(name),
            _ => None,
        },
    }
}

/// Registry kind of the thing that owns a param.
pub fn owner_kind(s: &Sequence, owner: Owner) -> Option<&str> {
    match owner {
        Owner::Effect { item, effect } => s.item(item)?.effects.iter().find(|e| e.id == effect).map(|e| e.kind.as_str()),
        Owner::Transition(id) => s.tracks().flat_map(|t| t.transitions.iter()).find(|x| x.id == id).map(|x| x.kind.as_str()),
        Owner::Generator(item) => match &s.item(item)?.kind {
            ItemKind::Generator(g) => Some(g.kind.as_str()),
            _ => None,
        },
    }
}

/// Apply row actions after the drawing pass. Starts file dialogs into `browse`.
pub fn apply_actions(cx: &mut AppCtx, ctx: &egui::Context, acts: &mut Vec<ParamAction>, browse: &mut Option<Browse>) {
    let seq = cx.seq;
    for a in acts.drain(..) {
        match a {
            ParamAction::Set { owner, name, change, label } => {
                edit::apply(cx, &label, change, |p, v| put_param(p, seq, owner, &name, v));
            }
            ParamAction::Seek(t) => cx.commands.push(Command::Seek(t)),
            ParamAction::Focus(r) => cx.panels.param_focus = Some(r),
            ParamAction::Browse { owner, name, title } => {
                let kind = cx.project.sequence(seq).and_then(|s| owner_kind(s, owner)).unwrap_or("").to_string();
                let exts = file_exts(&kind, &name);
                *browse = Some(Browse { owner, name, pending: dialogs::pick_file(ctx, &title, exts) });
            }
        }
    }
    // A dialog that closed: set the path as one undo step.
    if let Some(b) = browse {
        if let Some(res) = b.pending.poll() {
            let (owner, name) = (b.owner, b.name.clone());
            *browse = None;
            if let Some(path) = res {
                let cur = cx.project.sequence(seq).and_then(|s| get_param(s, owner, &name)).cloned();
                if let Some(cur) = cur {
                    let to = with_value(&cur, None, Value::Path(path.to_string_lossy().into_owned()), Rate::FPS_30);
                    cx.edit("Choose file", |p| put_param(p, seq, owner, &name, to));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: f64) -> Time {
        Time::from_secs(s)
    }

    #[test]
    fn stopwatch_and_diamond() {
        let r = Rate::FPS_30;
        let p = Param::new(Value::Float(50.0));
        let a = toggle_animation(&p, secs(1.0));
        assert_eq!(a.keys.len(), 1);
        assert_eq!(a.keys[0].t, secs(1.0));
        let b = toggle_key(&a, secs(2.0), r);
        assert_eq!(b.keys.len(), 2);
        let b = with_value(&b, Some(secs(2.0)), Value::Float(80.0), r);
        assert_eq!(b.eval(secs(2.0)), Value::Float(80.0));
        assert_eq!(b.eval(secs(1.5)), Value::Float(65.0));
        // Off: static at the value under the playhead.
        let s = toggle_animation(&b, secs(1.5));
        assert!(!s.animated());
        assert_eq!(s.value, Value::Float(65.0));
        // Removing the last key keeps its value.
        let one = toggle_key(&b, secs(1.0), r);
        let none = toggle_key(&one, secs(2.0), r);
        assert!(!none.animated());
        assert_eq!(none.value, Value::Float(80.0));
    }

    #[test]
    fn key_navigation_uses_half_frame_tolerance() {
        let r = Rate::FPS_30;
        let mut p = Param::new(Value::Float(0.0));
        for s in [0.0, 1.0, 2.0] {
            p.set_key(secs(s), Value::Float(s), Interp::Linear);
        }
        let near = secs(1.0) + Time(r.frame_duration().0 / 3);
        assert_eq!(key_at(&p, near, r), Some(1));
        assert_eq!(prev_key(&p, near, r), Some(secs(0.0)));
        assert_eq!(next_key(&p, near, r), Some(secs(2.0)));
        assert_eq!(next_key(&p, secs(2.0), r), None);
        // Editing near a key edits that key instead of adding one a few flicks away.
        let e = with_value(&p, Some(near), Value::Float(9.0), r);
        assert_eq!(e.keys.len(), 3);
        assert_eq!(e.keys[1].v, Value::Float(9.0));
    }
}
