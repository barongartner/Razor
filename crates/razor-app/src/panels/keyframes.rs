//! Keyframe editor: the value graph of one parameter (the one clicked in the Inspector, or the
//! selected item's first animated one). Drag keys in time and value (Shift: time only, Ctrl:
//! value only), double-click to add a key on the curve, Delete or right-click to remove, pick
//! the interpolation per key, and drag Bezier handles. Ctrl+scroll zooms, scroll pans.

use super::ParamRef;
use super::edit::{self, Change};
use super::param_ui;
use super::style::{self, Icon};
use crate::ctx::{AppCtx, Command};
use crate::panel::Panel;
use eframe::egui::{self, Color32, Id, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use razor_core::*;

#[derive(Default)]
pub struct KeyframeEditor {
    selected: Option<(ParamRef, usize)>,
    /// Visible item-local time range (None = fit the item).
    view: Option<(ParamRef, f64, f64)>,
    pending: Vec<(ParamRef, Change<Param>, &'static str)>,
    seek: Option<Time>,
}

/// Maps item-local seconds and parameter values to the graph rectangle.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct GraphMap {
    pub rect: Rect,
    pub t0: f64,
    pub t1: f64,
    pub v0: f64,
    pub v1: f64,
}

impl GraphMap {
    pub fn to_screen(&self, t: f64, v: f64) -> Pos2 {
        let x = self.rect.left() + ((t - self.t0) / (self.t1 - self.t0).max(1e-9)) as f32 * self.rect.width();
        let y = self.rect.bottom() - ((v - self.v0) / (self.v1 - self.v0).max(1e-12)) as f32 * self.rect.height();
        pos2(x, y)
    }
    pub fn from_screen(&self, p: Pos2) -> (f64, f64) {
        let t = self.t0 + ((p.x - self.rect.left()) / self.rect.width().max(1.0)) as f64 * (self.t1 - self.t0);
        let v = self.v0 + ((self.rect.bottom() - p.y) / self.rect.height().max(1.0)) as f64 * (self.v1 - self.v0);
        (t, v)
    }
}

/// Numbers a value graphs as: one for scalars, two for Vec2, none otherwise.
pub fn components(v: &Value) -> ([f64; 2], usize) {
    match v {
        Value::Float(x) => ([*x, 0.0], 1),
        Value::Int(x) => ([*x as f64, 0.0], 1),
        Value::Vec2(a) => (*a, 2),
        _ => ([0.0, 0.0], 0),
    }
}

/// Value range to show: everything the keys and the static value reach, padded 10%.
pub fn value_range(p: &Param) -> (f64, f64) {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    let mut take = |v: &Value| {
        let (c, n) = components(v);
        for x in &c[..n] {
            lo = lo.min(*x);
            hi = hi.max(*x);
        }
    };
    take(&p.value);
    for k in &p.keys {
        take(&k.v);
    }
    if !lo.is_finite() {
        return (0.0, 1.0);
    }
    let span = hi - lo;
    let pad = if span > 1e-9 { span * 0.1 } else { lo.abs().max(1.0) * 0.1 };
    (lo - pad, hi + pad)
}

/// Keep key `i` between its neighbours (a frame apart) and inside the item.
pub fn clamp_key_time(keys: &[Keyframe], i: usize, t: Time, frame: Time, duration: Time) -> Time {
    let lo = if i == 0 { Time::ZERO } else { keys[i - 1].t + frame };
    let hi = if i + 1 >= keys.len() { duration } else { keys[i + 1].t - frame };
    if lo > hi { keys[i].t } else { t.clamp(lo, hi) }
}

/// Bezier handle positions (seconds, value) for the segment from key `a` to key `b`.
pub fn bezier_handles(a: &Keyframe, b: &Keyframe, comp: usize) -> Option<[(f64, f64); 2]> {
    let Interp::Bezier { x1, y1, x2, y2 } = a.interp else { return None };
    let (ta, tb) = (a.t.secs(), b.t.secs());
    let (va, vb) = (components(&a.v).0[comp], components(&b.v).0[comp]);
    Some([(ta + x1 * (tb - ta), va + y1 * (vb - va)), (ta + x2 * (tb - ta), va + y2 * (vb - va))])
}

/// Turn a dragged handle position back into Bezier numbers. `which` is 0 for the outgoing
/// handle, 1 for the incoming one. y keeps its old value when the segment is flat.
pub fn handle_to_interp(a: &Keyframe, b: &Keyframe, comp: usize, which: usize, pt: (f64, f64)) -> Interp {
    let Interp::Bezier { mut x1, mut y1, mut x2, mut y2 } = a.interp else { return a.interp };
    let (ta, tb) = (a.t.secs(), b.t.secs());
    let (va, vb) = (components(&a.v).0[comp], components(&b.v).0[comp]);
    let x = ((pt.0 - ta) / (tb - ta).max(1e-9)).clamp(0.0, 1.0);
    let dv = vb - va;
    let y = if dv.abs() > 1e-12 { ((pt.1 - va) / dv).clamp(-2.0, 3.0) } else if which == 0 { y1 } else { y2 };
    if which == 0 {
        x1 = x;
        y1 = y;
    } else {
        x2 = x;
        y2 = y;
    }
    Interp::Bezier { x1, y1, x2, y2 }
}

pub fn interp_name(i: Interp) -> &'static str {
    match i {
        Interp::Hold => "Hold",
        Interp::Linear => "Linear",
        Interp::EaseIn => "Ease In",
        Interp::EaseOut => "Ease Out",
        Interp::EaseInOut => "Ease In/Out",
        Interp::Bezier { .. } => "Bezier",
    }
}

const INTERPS: [Interp; 6] = [Interp::Hold, Interp::Linear, Interp::EaseIn, Interp::EaseOut, Interp::EaseInOut, Interp::Bezier { x1: 0.33, y1: 0.0, x2: 0.67, y2: 1.0 }];

/// A tidy grid step: 1, 2 or 5 times a power of ten, about `target` wide.
pub fn nice_step(target: f64) -> f64 {
    if !(target > 0.0) || !target.is_finite() {
        return 1.0;
    }
    let p = 10f64.powf(target.log10().floor());
    let m = target / p;
    p * if m < 1.5 {
        1.0
    } else if m < 3.5 {
        2.0
    } else if m < 7.5 {
        5.0
    } else {
        10.0
    }
}

fn with_interp(p: &Param, i: usize, interp: Interp) -> Param {
    let mut n = p.clone();
    if let Some(k) = n.keys.get_mut(i) {
        k.interp = interp;
    }
    n
}

impl Panel for KeyframeEditor {
    fn title(&self) -> &str {
        "Keyframes"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        self.draw(ui, cx);
        let seq = cx.seq;
        for (r, ch, label) in std::mem::take(&mut self.pending) {
            edit::apply(cx, label, ch, |p, v| p.set_param_full(seq, r.item, r.effect, &r.param, v));
        }
        if let Some(t) = self.seek.take() {
            cx.commands.push(Command::Seek(t));
        }
    }
}

impl KeyframeEditor {
    fn draw(&mut self, ui: &mut Ui, cx: &AppCtx) {
        let Some(s) = cx.project.sequence(cx.seq) else { return };
        // Which parameter: the focused one, else the selected item's first animated one.
        let focus = cx.panels.param_focus.clone().filter(|r| s.item(r.item).is_some()).or_else(|| {
            let it = cx.selection.items.iter().find_map(|id| s.item(*id))?;
            it.effects.iter().find_map(|e| e.params.iter().find(|(_, p)| p.animated()).map(|(n, _)| ParamRef { item: it.id, effect: e.id, param: n.clone() }))
        });
        let Some(r) = focus else {
            style::empty_note(ui, "No parameter", "Click a parameter name in the Inspector to graph its keyframes here.");
            return;
        };
        let Some(item) = s.item(r.item) else { return };
        let Some(e) = item.effects.iter().find(|e| e.id == r.effect) else {
            style::empty_note(ui, "Effect removed", "The effect this graph showed is gone.");
            return;
        };
        let d = registry::get(&e.kind);
        let pd = d.and_then(|d| d.param_desc(&r.param));
        let fallback;
        let p = match e.params.get(&r.param) {
            Some(p) => p,
            None => {
                fallback = Param::new(pd.map(|x| x.default.clone()).unwrap_or(Value::Float(0.0)));
                &fallback
            }
        };
        let rate = s.settings.rate;
        let frame = rate.frame_duration();
        let local = cx.playhead - item.start;
        if self.selected.as_ref().map(|(sr, i)| *sr != r || *i >= p.keys.len()).unwrap_or(false) {
            self.selected = None;
        }
        let sel = self.selected.as_ref().map(|(_, i)| *i);

        // Header.
        style::toolbar(ui, |ui| {
            let path = format!("{}  >  {}  >  {}", item.name, d.map(|d| d.name).unwrap_or(&e.kind), pd.map(|x| x.label).unwrap_or(&r.param));
            ui.label(egui::RichText::new(path).font(style::small()).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if style::icon_button(ui, Icon::Grid, false, "Fit the whole item").clicked() {
                    self.view = None;
                }
                ui.add_enabled_ui(sel.is_some(), |ui| {
                    if style::icon_button(ui, Icon::Trash, false, "Delete keyframe (Delete)").clicked() {
                        if let Some(i) = sel {
                            self.remove_key(&r, p, i);
                        }
                    }
                    let cur = sel.and_then(|i| p.keys.get(i)).map(|k| k.interp);
                    for it in INTERPS.iter().rev() {
                        let on = cur.map(|c| std::mem::discriminant(&c) == std::mem::discriminant(it)).unwrap_or(false);
                        if ui.selectable_label(on, egui::RichText::new(interp_name(*it)).font(style::small())).clicked() && !on {
                            if let Some(i) = sel {
                                self.pending.push((r.clone(), Change::Commit { from: p.clone(), to: with_interp(p, i, *it) }, "Keyframe interpolation"));
                            }
                        }
                    }
                });
            });
        });

        if !p.animated() {
            ui.label(egui::RichText::new("Not animated yet: turn on the stopwatch in the Inspector, or double-click the graph to add a keyframe.").font(style::small()).color(style::dim(ui)));
        }

        // Graph area: value axis on the left, ruler on top.
        let avail = ui.available_rect_before_wrap();
        let (outer, resp) = ui.allocate_exact_size(avail.size().max(vec2(120.0, 80.0)), Sense::click_and_drag());
        let axis_w = 46.0;
        let ruler_h = 16.0;
        let plot = Rect::from_min_max(pos2(outer.left() + axis_w, outer.top() + ruler_h), outer.max - vec2(6.0, 6.0));
        let dur = item.duration.secs();
        let (mut t0, mut t1) = match &self.view {
            Some((vr, a, b)) if *vr == r => (*a, *b),
            _ => (0.0, dur.max(frame.secs())),
        };
        // Zoom and pan.
        if resp.hovered() {
            let (scroll, ctrl, pos) = ui.input(|i| (i.smooth_scroll_delta, i.modifiers.ctrl, i.pointer.hover_pos()));
            if ctrl && scroll.y != 0.0 {
                let pivot = pos.map(|p| t0 + ((p.x - plot.left()) / plot.width()) as f64 * (t1 - t0)).unwrap_or((t0 + t1) / 2.0);
                let k = (1.0 - scroll.y as f64 * 0.002).clamp(0.5, 2.0);
                t0 = pivot - (pivot - t0) * k;
                t1 = pivot + (t1 - pivot) * k;
                self.view = Some((r.clone(), t0, t1));
            } else if scroll.x != 0.0 || (scroll.y != 0.0 && self.view.is_some()) {
                let d = -(scroll.x + scroll.y) as f64 / plot.width() as f64 * (t1 - t0);
                t0 += d;
                t1 += d;
                self.view = Some((r.clone(), t0, t1));
            }
        }
        let (v0, v1) = value_range(p);
        let (v0, v1) = match pd.and_then(|x| x.soft) {
            Some((a, b)) if !p.animated() => (a.min(v0), b.max(v1)),
            _ => (v0, v1),
        };
        let map = GraphMap { rect: plot, t0, t1, v0, v1 };
        let (_, ncomp) = components(&p.value);
        let painter = ui.painter_at(outer);

        // Background, grid, labels.
        painter.rect_filled(outer, 0.0, style::well(ui));
        let grid = Stroke::new(1.0, style::line(ui).gamma_multiply(0.5));
        let vstep = nice_step((v1 - v0) / (plot.height() / 36.0).max(1.0) as f64);
        if ncomp > 0 {
            let mut v = (v0 / vstep).ceil() * vstep;
            while v <= v1 {
                let y = map.to_screen(0.0, v).y;
                painter.hline(plot.x_range(), y, grid);
                painter.text(pos2(plot.left() - 4.0, y), egui::Align2::RIGHT_CENTER, super::widgets::value::format_value(v, super::widgets::value::decimals_for(vstep), ""), egui::FontId::proportional(9.5), style::dim(ui));
                v += vstep;
            }
        }
        let tstep = nice_step((t1 - t0) / (plot.width() / 120.0).max(1.0) as f64).max(frame.secs());
        let mut t = (t0 / tstep).ceil() * tstep;
        while t <= t1 {
            let x = map.to_screen(t, v0).x;
            painter.vline(x, plot.y_range(), grid);
            painter.text(pos2(x + 2.0, outer.top() + 2.0), egui::Align2::LEFT_TOP, Time::from_secs(t).timecode(rate), egui::FontId::monospace(9.5), style::dim(ui));
            t += tstep;
        }
        // Outside the item: shaded.
        let shade = Color32::from_black_alpha(70);
        let (xs, xe) = (map.to_screen(0.0, v0).x, map.to_screen(dur, v0).x);
        if xs > plot.left() {
            painter.rect_filled(Rect::from_min_max(plot.min, pos2(xs, plot.bottom())), 0.0, shade);
        }
        if xe < plot.right() {
            painter.rect_filled(Rect::from_min_max(pos2(xe, plot.top()), plot.max), 0.0, shade);
        }

        // Curves.
        let colors = [Color32::from_rgb(230, 230, 230), Color32::from_rgb(120, 200, 120)];
        let steps = (plot.width() / 2.0).max(8.0) as usize;
        for c in 0..ncomp {
            let col = if ncomp == 2 { [Color32::from_rgb(232, 110, 110), Color32::from_rgb(110, 200, 120)][c] } else { colors[0] };
            let pts: Vec<Pos2> = (0..=steps)
                .map(|i| {
                    let t = t0 + (t1 - t0) * i as f64 / steps as f64;
                    let v = components(&p.eval(Time::from_secs(t))).0[c];
                    map.to_screen(t, v)
                })
                .collect();
            painter.add(egui::Shape::line(pts, Stroke::new(1.6, col)));
        }

        // Interaction targets: keys, then Bezier handles.
        let key_pos = |k: &Keyframe, c: usize| -> Pos2 {
            if ncomp == 0 { pos2(map.to_screen(k.t.secs(), v0).x, plot.center().y) } else { map.to_screen(k.t.secs(), components(&k.v).0[c]) }
        };
        // A drag is recognised a few pixels after the press: hit-test where the press was.
        let hover = if resp.drag_started() { ui.input(|i| i.pointer.press_origin()).or(resp.hover_pos()) } else { resp.hover_pos() };
        let mut hot_key: Option<(usize, usize)> = None;
        let mut hot_handle: Option<(usize, usize, usize)> = None;
        if let Some(h) = hover {
            for (i, k) in p.keys.iter().enumerate() {
                for c in 0..ncomp.max(1) {
                    if key_pos(k, c).distance(h) < 7.0 {
                        hot_key = Some((i, c));
                    }
                }
            }
            if hot_key.is_none() {
                for i in 0..p.keys.len().saturating_sub(1) {
                    for c in 0..ncomp {
                        if let Some(hs) = bezier_handles(&p.keys[i], &p.keys[i + 1], c) {
                            for (w, hp) in hs.iter().enumerate() {
                                if map.to_screen(hp.0, hp.1).distance(h) < 6.0 {
                                    hot_handle = Some((i, c, w));
                                }
                            }
                        }
                    }
                }
            }
        }

        // Drag state lives in egui memory so it survives frames.
        let did = Id::unique(("kf_drag", &r));
        #[derive(Clone, Copy)]
        enum Grab {
            Key(usize, usize),
            Handle(usize, usize, usize),
        }
        let mut grab: Option<Grab> = ui.data(|d| d.get_temp::<Option<Grab>>(did)).flatten();
        if resp.drag_started() {
            grab = hot_key.map(|(i, c)| Grab::Key(i, c)).or(hot_handle.map(|(i, c, w)| Grab::Handle(i, c, w)));
            if let Some(Grab::Key(i, _)) = grab {
                self.selected = Some((r.clone(), i));
            }
        }
        let mut new: Option<Param> = None;
        if resp.dragged() {
            if let (Some(g), Some(pos)) = (grab, resp.interact_pointer_pos()) {
                let (mods_shift, mods_ctrl) = ui.input(|i| (i.modifiers.shift, i.modifiers.ctrl));
                let (tt, vv) = map.from_screen(pos);
                match g {
                    Grab::Key(i, c) if i < p.keys.len() => {
                        let mut n = p.clone();
                        let k = &n.keys[i];
                        let t = if mods_ctrl { k.t } else { clamp_key_time(&n.keys, i, Time::from_secs(tt).round_frame(rate), frame, item.duration) };
                        let v = if mods_shift || ncomp == 0 {
                            k.v.clone()
                        } else {
                            let mut comp = components(&k.v).0;
                            comp[c] = vv;
                            match (&k.v, pd) {
                                (Value::Int(_), _) => Value::Int(vv.round() as i64),
                                (Value::Vec2(_), _) => Value::Vec2(comp),
                                (_, Some(d)) if d.min < d.max => Value::Float(vv.clamp(d.min, d.max)),
                                _ => Value::Float(vv),
                            }
                        };
                        n.keys[i].t = t;
                        n.keys[i].v = v;
                        new = Some(n);
                    }
                    Grab::Handle(i, c, w) if i + 1 < p.keys.len() => {
                        let mut n = p.clone();
                        n.keys[i].interp = handle_to_interp(&p.keys[i], &p.keys[i + 1], c, w, (tt, vv));
                        new = Some(n);
                    }
                    _ => {}
                }
            }
        }
        if resp.drag_stopped() {
            grab = None;
        }
        ui.data_mut(|d| d.insert_temp(did, grab));
        let ch = edit::track(ui, did, p, new.clone());
        if !ch.is_none() {
            self.pending.push((r.clone(), ch, "Move keyframe"));
        }
        let shown = new.as_ref().unwrap_or(p);

        if resp.clicked() {
            if let Some((i, _)) = hot_key {
                self.selected = Some((r.clone(), i));
                self.seek = Some(item.start + p.keys[i].t);
            } else if let Some(pos) = resp.interact_pointer_pos() {
                if pos.y < plot.top() {
                    // Ruler click seeks.
                    self.seek = Some(item.start + Time::from_secs(map.from_screen(pos).0).clamp(Time::ZERO, item.duration).round_frame(rate));
                } else {
                    self.selected = None;
                }
            }
        }
        if resp.double_clicked() && hot_key.is_none() && pd.map(|x| x.keyframable).unwrap_or(true) {
            if let Some(pos) = resp.interact_pointer_pos() {
                let t = Time::from_secs(map.from_screen(pos).0).round_frame(rate).clamp(Time::ZERO, item.duration);
                let mut n = p.clone();
                if !n.animated() {
                    n.set_key(t, p.value.clone(), Interp::Linear);
                } else {
                    let v = p.eval(t);
                    n.set_key(t, v, Interp::Linear);
                }
                self.pending.push((r.clone(), Change::Commit { from: p.clone(), to: n }, "Add keyframe"));
            }
        }
        if let Some((i, _)) = hot_key {
            resp.context_menu(|ui| {
                for it in INTERPS {
                    if ui.button(interp_name(it)).clicked() {
                        self.pending.push((r.clone(), Change::Commit { from: p.clone(), to: with_interp(p, i, it) }, "Keyframe interpolation"));
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button("Delete keyframe").clicked() {
                    self.remove_key(&r, p, i);
                    ui.close();
                }
            });
        }
        if let Some(i) = sel {
            if resp.hovered() && ui.input_mut(|inp| inp.consume_key(egui::Modifiers::NONE, egui::Key::Delete) || inp.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)) {
                self.remove_key(&r, p, i);
            }
        }

        // Keys and handles on top.
        for i in 0..shown.keys.len() {
            for c in 0..ncomp {
                if i + 1 < shown.keys.len() {
                    if let Some(hs) = bezier_handles(&shown.keys[i], &shown.keys[i + 1], c) {
                        let a = key_pos(&shown.keys[i], c);
                        let b = key_pos(&shown.keys[i + 1], c);
                        let h0 = map.to_screen(hs[0].0, hs[0].1);
                        let h1 = map.to_screen(hs[1].0, hs[1].1);
                        let hs_col = style::KEY.gamma_multiply(0.8);
                        painter.line_segment([a, h0], Stroke::new(1.0, hs_col));
                        painter.line_segment([b, h1], Stroke::new(1.0, hs_col));
                        painter.circle_filled(h0, 3.0, hs_col);
                        painter.circle_filled(h1, 3.0, hs_col);
                    }
                }
            }
        }
        for (i, k) in shown.keys.iter().enumerate() {
            for c in 0..ncomp.max(1) {
                let pnt = key_pos(k, c);
                let is_sel = sel == Some(i);
                let hot = hot_key.map(|h| h.0 == i).unwrap_or(false);
                let rr = if hot || is_sel { 6.0 } else { 5.0 };
                let col = if is_sel { Color32::from_rgb(255, 200, 70) } else { style::KEY };
                let pts = vec![pnt + vec2(0.0, -rr), pnt + vec2(rr, 0.0), pnt + vec2(0.0, rr), pnt + vec2(-rr, 0.0)];
                painter.add(egui::Shape::convex_polygon(pts, col, Stroke::new(1.0, Color32::from_black_alpha(160))));
            }
        }
        // Playhead.
        let px = map.to_screen(local.secs(), v0).x;
        if px >= plot.left() && px <= plot.right() {
            painter.vline(px, outer.top()..=plot.bottom(), Stroke::new(1.0, style::PLAYHEAD));
        }
        let _ = param_ui::key_at;
    }

    fn remove_key(&mut self, r: &ParamRef, p: &Param, i: usize) {
        let mut n = p.clone();
        if i < n.keys.len() {
            if n.keys.len() == 1 {
                n.value = n.keys[0].v.clone();
            }
            n.keys.remove(i);
            self.pending.push((r.clone(), Change::Commit { from: p.clone(), to: n }, "Delete keyframe"));
            self.selected = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(t: f64, v: f64, interp: Interp) -> Keyframe {
        Keyframe { t: Time::from_secs(t), v: Value::Float(v), interp }
    }

    #[test]
    fn graph_map_round_trips() {
        let m = GraphMap { rect: Rect::from_min_size(pos2(10.0, 20.0), vec2(200.0, 100.0)), t0: 0.0, t1: 4.0, v0: -50.0, v1: 150.0 };
        let p = m.to_screen(1.0, 100.0);
        assert!((p.x - 60.0).abs() < 1e-4 && (p.y - 45.0).abs() < 1e-4);
        let (t, v) = m.from_screen(p);
        assert!((t - 1.0).abs() < 1e-6 && (v - 100.0).abs() < 1e-4);
    }

    #[test]
    fn keys_stay_in_order() {
        let keys = vec![key(0.0, 0.0, Interp::Linear), key(1.0, 1.0, Interp::Linear), key(2.0, 0.0, Interp::Linear)];
        let f = Rate::FPS_30.frame_duration();
        let dur = Time::from_secs(3.0);
        assert_eq!(clamp_key_time(&keys, 1, Time::from_secs(5.0), f, dur), Time::from_secs(2.0) - f);
        assert_eq!(clamp_key_time(&keys, 1, Time::from_secs(-1.0), f, dur), f);
        assert_eq!(clamp_key_time(&keys, 2, Time::from_secs(9.0), f, dur), dur);
        assert_eq!(clamp_key_time(&keys, 0, Time::from_secs(-1.0), f, dur), Time::ZERO);
    }

    #[test]
    fn bezier_handles_round_trip() {
        let a = key(1.0, 10.0, Interp::Bezier { x1: 0.25, y1: 0.1, x2: 0.75, y2: 0.9 });
        let b = key(3.0, 30.0, Interp::Linear);
        let hs = bezier_handles(&a, &b, 0).unwrap();
        assert!((hs[0].0 - 1.5).abs() < 1e-9 && (hs[0].1 - 12.0).abs() < 1e-9);
        assert!((hs[1].0 - 2.5).abs() < 1e-9 && (hs[1].1 - 28.0).abs() < 1e-9);
        let moved = handle_to_interp(&a, &b, 0, 1, (2.0, 40.0));
        assert_eq!(moved, Interp::Bezier { x1: 0.25, y1: 0.1, x2: 0.5, y2: 1.5 });
        // Flat segment keeps y.
        let flat_b = key(3.0, 10.0, Interp::Linear);
        let Interp::Bezier { x1, y1, x2, y2 } = handle_to_interp(&a, &flat_b, 0, 0, (1.5, 99.0)) else { panic!() };
        assert_eq!((x1, y1, x2, y2), (0.25, 0.1, 0.75, 0.9));
        assert!(bezier_handles(&b, &a, 0).is_none());
    }

    #[test]
    fn ranges_and_steps() {
        let mut p = Param::new(Value::Float(50.0));
        assert_eq!(value_range(&p), (45.0, 55.0));
        p.set_key(Time::ZERO, Value::Float(0.0), Interp::Linear);
        p.set_key(Time::from_secs(1.0), Value::Float(100.0), Interp::Linear);
        let (a, b) = value_range(&p);
        assert!((a + 10.0).abs() < 1e-9 && (b - 110.0).abs() < 1e-9);
        assert_eq!(nice_step(0.7), 0.5);
        assert_eq!(nice_step(17.0), 20.0);
        assert_eq!(nice_step(3.6), 5.0);
        assert_eq!(value_range(&Param::new(Value::Bool(true))), (0.0, 1.0));
    }
}
