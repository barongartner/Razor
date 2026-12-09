//! Keyframes on timeline clips, Premiere style: a clip shows the keyframes of one parameter as
//! small diamonds across its body. Which parameter: the one picked in the clip menu's
//! "Show Keyframes", else the one focused in the Inspector (when it's on this clip), else the
//! clip's first animated parameter. Click a diamond to select it (the Inspector and the
//! keyframe graph follow), drag it to move it in time (snaps to the playhead and to frames,
//! stays inside the clip and between its neighbours); the move is one undo step on release.

use super::*;
use crate::panels::ParamRef;
use eframe::egui::{Color32, Painter, Shape, Stroke};
use razor_core::registry;

/// Half the diamond's width (Design.md: 9 px diamond).
const KEY_R: f32 = 4.5;
/// How far from a diamond a press still grabs it.
const KEY_GRAB: f32 = 6.0;

/// What a clip shows: a parameter of one of its effects, or nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyShow {
    Param(EffectId, String),
    Hidden,
}

/// A keyframe on the timeline: item, effect, parameter and its item-local time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyRef {
    pub item: ItemId,
    pub effect: EffectId,
    pub param: String,
    pub t: Time,
}

#[derive(Clone, Debug)]
pub(super) struct KeyDrag {
    key: KeyRef,
    origin_x: f32,
    /// Allowed local times: after the previous key and before the next, inside the clip.
    lo: Time,
    hi: Time,
    now: Time,
}

fn label_of(kind: &str, param: &str) -> String {
    registry::get(kind).and_then(|d| d.param_desc(param)).map(|p| p.label.to_string()).unwrap_or_else(|| param.to_string())
}

fn effect_name(kind: &str) -> String {
    registry::get(kind).map(|d| d.name.to_string()).unwrap_or_else(|| kind.to_string())
}

impl TimelineView {
    /// The parameter whose keyframes `it` shows, if it has any keyframes.
    pub fn shown_param<'a>(&self, cx: &AppCtx, it: &'a Item) -> Option<(&'a EffectInstance, &'a str, &'a Param)> {
        let pick = |e: EffectId, name: &str| -> Option<(&'a EffectInstance, &'a str, &'a Param)> {
            let fx = it.effects.iter().find(|x| x.id == e)?;
            let (n, p) = fx.params.get_key_value(name)?;
            Some((fx, n.as_str(), p))
        };
        let chosen = match self.key_show.get(&it.id) {
            Some(KeyShow::Hidden) => return None,
            Some(KeyShow::Param(e, n)) => pick(*e, n),
            None => cx.panels.param_focus.as_ref().filter(|f| f.item == it.id).and_then(|f| pick(f.effect, &f.param)).filter(|x| x.2.animated()).or_else(|| {
                it.effects.iter().find_map(|e| e.params.iter().find(|(_, p)| p.animated()).map(|(n, p)| (e, n.as_str(), p)))
            }),
        };
        chosen.filter(|x| x.2.animated())
    }

    /// Screen y of a clip's keyframe row: the middle of its body under the name strip.
    fn key_y(r: Rect) -> f32 {
        if r.height() >= 26.0 { (r.top() + 16.0 + r.bottom()) / 2.0 } else { r.center().y }
    }

    /// The keyframe diamond under screen position `p`, on whatever clip is there.
    pub fn key_hit(&self, cx: &AppCtx, map: &TimeMap, tracks: Rect, p: Pos2) -> Option<KeyRef> {
        let cy = p.y - tracks.top() + self.scroll_y;
        let row = self.rows.at(cy)?;
        let track = cx.sequence().track(row.track)?;
        let r = Rect::from_min_size(pos2(tracks.left(), tracks.top() + row.y - self.scroll_y), vec2(tracks.width(), row.h)).shrink2(vec2(0.0, 1.0));
        if (p.y - Self::key_y(r)).abs() > KEY_GRAB + 1.0 {
            return None;
        }
        let t = map.time(p.x);
        let tol = map.dur(KEY_GRAB);
        let i = track.items.partition_point(|it| it.end() <= t - tol);
        for it in track.items[i..].iter().take_while(|it| it.start <= t + tol) {
            let Some((e, name, param)) = self.shown_param(cx, it) else { continue };
            let best = param.keys.iter().map(|k| ((map.x(it.start + k.t) - p.x).abs(), k.t)).filter(|(d, _)| *d <= KEY_GRAB).min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, kt)) = best {
                return Some(KeyRef { item: it.id, effect: e.id, param: name.to_string(), t: kt });
            }
        }
        None
    }

    /// Select a keyframe: its clip becomes the selection and the Inspector and the keyframe
    /// graph show its parameter.
    pub fn select_key(&mut self, cx: &mut AppCtx, k: &KeyRef) {
        if !cx.selection.items.contains(&k.item) {
            cx.selection.items = vec![k.item];
        }
        cx.selection.cue = None;
        cx.selection.transition = None;
        cx.selection.effect = Some((k.item, k.effect));
        cx.panels.param_focus = Some(ParamRef { item: k.item, effect: k.effect, param: k.param.clone() });
        // Keep showing this parameter on the clip even when focus moves elsewhere.
        self.key_show.insert(k.item, KeyShow::Param(k.effect, k.param.clone()));
        self.key_sel = Some(k.clone());
    }

    pub fn start_key_drag(&mut self, cx: &mut AppCtx, k: KeyRef, x: f32) {
        let s = cx.sequence();
        let Some(it) = s.item(k.item) else { return };
        let Some(p) = it.effects.iter().find(|e| e.id == k.effect).and_then(|e| e.params.get(&k.param)) else { return };
        let Some(i) = p.keys.iter().position(|kf| kf.t == k.t) else { return };
        let frame = s.settings.rate.frame_duration();
        let lo = if i == 0 { Time::ZERO } else { p.keys[i - 1].t + frame };
        let hi = p.keys.get(i + 1).map(|n| n.t - frame).unwrap_or(it.duration - frame).max(lo);
        self.select_key(cx, &k);
        self.key_drag = Some(KeyDrag { now: k.t, key: k, origin_x: x, lo, hi });
    }

    pub fn update_key_drag(&mut self, cx: &AppCtx, map: &TimeMap, x: f32, mods: egui::Modifiers) {
        let Some(d) = self.key_drag.as_mut() else { return };
        let Some(it) = cx.sequence().item(d.key.item) else { return };
        let rate = cx.rate();
        let mut at = (it.start + d.key.t + map.dur(x - d.origin_x)).round_frame(rate);
        self.snap_at = None;
        if self.snapping != mods.shift {
            let tol = map.dur(SNAP_PX);
            // The playhead, the clip's own ends, and the timeline's other snap points.
            for p in [cx.playhead, it.start, it.end()] {
                if (p - at).abs() <= tol {
                    at = p;
                    self.snap_at = Some(p);
                    break;
                }
            }
        }
        d.now = (at - it.start).clamp(d.lo, d.hi);
        if self.snap_at.is_some_and(|s| s - it.start != d.now) {
            self.snap_at = None;
        }
    }

    /// Let go: move the key (value and easing kept) as one undo step.
    pub fn finish_key_drag(&mut self, cx: &mut AppCtx) {
        self.snap_at = None;
        let Some(d) = self.key_drag.take() else { return };
        if d.now == d.key.t {
            return;
        }
        let seq = cx.seq;
        let k = d.key.clone();
        let to = d.now;
        let done = cx.edit("Move Keyframe", |p| {
            let it = p.seq(seq)?.item(k.item).ok_or_else(|| EditError::NotFound(k.item.to_string()))?;
            let mut param = it.effects.iter().find(|e| e.id == k.effect).and_then(|e| e.params.get(&k.param)).cloned().ok_or_else(|| EditError::NotFound(k.param.clone()))?;
            let kf = param.keys.iter().find(|x| x.t == k.t).cloned().ok_or_else(|| EditError::NotFound("keyframe".into()))?;
            param.remove_key(k.t);
            param.set_key(to, kf.v, kf.interp);
            p.set_param_full(seq, k.item, k.effect, &k.param, param)
        });
        if done.is_some() {
            self.key_sel = Some(KeyRef { t: to, ..k });
        }
    }

    pub fn key_dragging(&self) -> bool {
        self.key_drag.is_some()
    }

    /// Diamonds for one clip (called from `paint_item`).
    pub(super) fn paint_keys(&self, p: &Painter, cx: &AppCtx, map: TimeMap, it: &Item, r: Rect, reg: &Regions) {
        if r.width() < 12.0 || r.height() < 14.0 {
            return;
        }
        let Some((e, name, param)) = self.shown_param(cx, it) else { return };
        let y = Self::key_y(r);
        // Diamonds on the first and last frame stick out by half their width.
        let kp = p.with_clip_rect(r.expand2(vec2(KEY_R + 1.0, 0.0)).intersect(reg.tracks));
        // A faint line through the keys, so a lone key still reads as "keyframes here".
        kp.hline(r.left() + 2.0..=r.right() - 2.0, y, Stroke::new(1.0, Color32::from_black_alpha(70)));
        let drag = self.key_drag.as_ref().filter(|d| d.key.item == it.id && d.key.effect == e.id && d.key.param == name);
        for k in &param.keys {
            let moving = drag.is_some_and(|d| d.key.t == k.t);
            let t = if moving { drag.map(|d| d.now).unwrap_or(k.t) } else { k.t };
            let x = map.x(it.start + t);
            if x < r.left() - KEY_R || x > r.right() + KEY_R {
                continue;
            }
            let sel = moving || self.key_sel.as_ref().is_some_and(|s| s.item == it.id && s.effect == e.id && s.param == name && s.t == k.t);
            diamond(&kp, pos2(x, y), if sel { theme::ACCENT } else { theme::TEXT });
        }
        // Which parameter, at the clip's right end when there's room.
        if r.width() > 120.0 && r.height() >= 40.0 {
            let txt = label_of(&e.kind, name);
            let right = r.right().min(reg.tracks.right()) - 6.0;
            kp.text(pos2(right, r.bottom() - 4.0), egui::Align2::RIGHT_BOTTOM, txt, theme::body(10.0), theme::alpha(theme::TEXT_ON_CLIP, 0.7));
        }
    }

    /// Clip menu: Show Keyframes > effect > parameter.
    pub(super) fn key_menu(&mut self, ui: &mut egui::Ui, cx: &AppCtx, item: ItemId) {
        let Some(it) = cx.sequence().item(item) else { return };
        let shown = self.shown_param(cx, it).map(|(e, n, _)| (e.id, n.to_string()));
        ui.menu_button("Show Keyframes", |ui| {
            let hidden = self.key_show.get(&item) == Some(&KeyShow::Hidden);
            if ui.selectable_label(hidden, "None").clicked() {
                self.key_show.insert(item, KeyShow::Hidden);
                ui.close();
            }
            ui.separator();
            for e in &it.effects {
                let Some(d) = registry::get(&e.kind) else { continue };
                let params: Vec<_> = d.params.iter().filter(|p| p.keyframable).collect();
                if params.is_empty() {
                    continue;
                }
                ui.menu_button(effect_name(&e.kind), |ui| {
                    for pd in params {
                        let n = e.params.get(pd.name).map(|p| p.keys.len()).unwrap_or(0);
                        let label = if n > 0 { format!("{}  ({n} keys)", pd.label) } else { pd.label.to_string() };
                        let on = shown.as_ref().is_some_and(|(id, name)| *id == e.id && name == pd.name);
                        if ui.selectable_label(on, label).clicked() {
                            self.key_show.insert(item, KeyShow::Param(e.id, pd.name.to_string()));
                            ui.close();
                        }
                    }
                });
            }
        });
    }

    /// Script hook: show a parameter's keyframes on a clip.
    pub fn show_keys(&mut self, item: ItemId, effect: EffectId, param: &str) {
        self.key_show.insert(item, KeyShow::Param(effect, param.to_string()));
    }

    /// Script hook: drag a key by `dt` through the same calls as the mouse; `finish` false
    /// leaves the drag open for a screenshot.
    pub fn script_key_drag(&mut self, cx: &mut AppCtx, k: KeyRef, dt: Time, finish: bool) {
        let Some(g) = self.last else { return };
        let Some(start) = cx.sequence().item(k.item).map(|i| i.start) else { return };
        let x0 = g.map.x(start + k.t);
        self.start_key_drag(cx, k, x0);
        self.update_key_drag(cx, &g.map, x0 + g.map.px(dt), egui::Modifiers::NONE);
        if finish {
            self.finish_key_drag(cx);
        }
    }
}

fn diamond(p: &Painter, c: Pos2, fill: Color32) {
    let r = KEY_R;
    let pts = vec![pos2(c.x, c.y - r), pos2(c.x + r, c.y), pos2(c.x, c.y + r), pos2(c.x - r, c.y)];
    // Design.md: on clips the diamond gets a 1 px #0E0F12 outline.
    p.add(Shape::convex_polygon(pts, fill, Stroke::new(1.0, theme::BG0)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: f64) -> Time {
        Time::from_secs(v)
    }

    /// A title on V1 at 2 s, 6 s long, with opacity keys at 0.5, 2 and 4 s (item-local).
    fn cx() -> (AppCtx, ItemId, EffectId) {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let v1 = p.sequence(seq).unwrap().video_tracks[0].id;
        let it = p.add_text(seq, v1, s(2.0), s(6.0), "Hi").unwrap();
        let e = p.sequence(seq).unwrap().item(it).unwrap().effects.iter().find(|e| e.kind == "razor.opacity").unwrap().id;
        for (t, v) in [(0.5, 0.0), (2.0, 100.0), (4.0, 50.0)] {
            p.set_keyframe(seq, it, e, "opacity", s(t), Value::Float(v), Interp::Linear).unwrap();
        }
        (AppCtx::new(p), it, e)
    }

    fn view(cx: &AppCtx) -> (TimelineView, TimeMap, Rect) {
        let mut v = TimelineView::default();
        v.rows.build(cx.sequence(), &v.heights);
        let tracks = Rect::from_min_size(pos2(0.0, 0.0), vec2(2000.0, 400.0));
        (v, TimeMap { x0: 0.0, scroll: 0.0, pps: 100.0 }, tracks)
    }

    fn keys(cx: &AppCtx, it: ItemId, e: EffectId) -> Vec<(Time, Value)> {
        let i = cx.sequence().item(it).unwrap();
        i.effects.iter().find(|x| x.id == e).unwrap().params["opacity"].keys.iter().map(|k| (k.t, k.v.clone())).collect()
    }

    #[test]
    fn shows_the_animated_param_and_hits_its_diamonds() {
        let (cx, it, e) = cx();
        let (mut v, map, tracks) = view(&cx);
        let item = cx.sequence().item(it).unwrap();
        let (fx, name, _) = v.shown_param(&cx, item).unwrap();
        assert_eq!((fx.id, name), (e, "opacity"));
        let row = *v.rows.of_index(TrackKind::Video, 0).unwrap();
        let r = Rect::from_min_size(pos2(0.0, row.y), vec2(2000.0, row.h)).shrink2(vec2(0.0, 1.0));
        let y = TimelineView::key_y(r);
        // Key at local 2 s = sequence 4 s = x 400.
        let k = v.key_hit(&cx, &map, tracks, pos2(403.0, y)).unwrap();
        assert_eq!((k.item, k.t), (it, s(2.0)));
        assert!(v.key_hit(&cx, &map, tracks, pos2(450.0, y)).is_none());
        assert!(v.key_hit(&cx, &map, tracks, pos2(400.0, y + 15.0)).is_none(), "off the key row");
        v.key_show.insert(it, KeyShow::Hidden);
        assert!(v.key_hit(&cx, &map, tracks, pos2(400.0, y)).is_none());
    }

    #[test]
    fn dragging_moves_one_key_between_its_neighbours() {
        let (mut cx, it, e) = cx();
        let (mut v, map, _) = view(&cx);
        v.snapping = false;
        let k = KeyRef { item: it, effect: e, param: "opacity".into(), t: s(2.0) };
        v.start_key_drag(&mut cx, k.clone(), 400.0);
        assert_eq!(cx.panels.param_focus.as_ref().map(|f| f.param.as_str()), Some("opacity"));
        v.update_key_drag(&cx, &map, 450.0, egui::Modifiers::NONE);
        v.finish_key_drag(&mut cx);
        assert_eq!(keys(&cx, it, e)[1], (s(2.5), Value::Float(100.0)), "value kept");
        assert_eq!(cx.history.undo_label(), Some("Move Keyframe"));
        // Can't pass the next key (4 s): stops a frame before it.
        let k = KeyRef { t: s(2.5), ..k };
        v.start_key_drag(&mut cx, k, 450.0);
        v.update_key_drag(&cx, &map, 1500.0, egui::Modifiers::NONE);
        v.finish_key_drag(&mut cx);
        let frame = cx.rate().frame_duration();
        assert_eq!(keys(&cx, it, e)[1].0, s(4.0) - frame);
        assert_eq!(keys(&cx, it, e).len(), 3);
        cx.history.undo(&mut cx.project);
        cx.history.undo(&mut cx.project);
        assert_eq!(keys(&cx, it, e)[1].0, s(2.0));
    }

    #[test]
    fn snaps_to_the_playhead() {
        let (mut cx, it, e) = cx();
        let (mut v, map, _) = view(&cx);
        cx.playhead = s(3.0);
        let k = KeyRef { item: it, effect: e, param: "opacity".into(), t: s(0.5) };
        v.start_key_drag(&mut cx, k, 250.0);
        v.update_key_drag(&cx, &map, 296.0, egui::Modifiers::NONE);
        assert_eq!(v.snap_at, Some(s(3.0)));
        v.finish_key_drag(&mut cx);
        assert_eq!(keys(&cx, it, e)[0].0, s(1.0));
    }
}
