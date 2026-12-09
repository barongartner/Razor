//! Scripted timeline interaction for the benchmark and screenshots: zoom sweeps, scrolling, a
//! clip drag and a live trim, driven through the same code paths as the mouse.

use super::*;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ScriptKind {
    ZoomSweep,
    Scroll,
    Move,
    Trim,
}

#[derive(Clone, Debug)]
pub struct Script {
    pub kind: ScriptKind,
    pub frame: u32,
    pub total: u32,
    /// Stop half-way and keep the drag open (screenshots of a drag in progress).
    pub hold: bool,
    origin: Option<Pos2>,
}

impl Script {
    pub fn new(kind: ScriptKind, total: u32, hold: bool) -> Script {
        Script { kind, frame: 0, total: total.max(2), hold, origin: None }
    }
    pub fn finished(&self) -> bool {
        !self.hold && self.frame >= self.total
    }
}

impl TimelineView {
    pub(super) fn run_script(&mut self, ui: &egui::Ui, cx: &mut AppCtx, reg: &Regions, rate: Rate) {
        let Some(mut s) = self.script.take() else { return };
        if s.finished() {
            self.script = Some(s);
            return;
        }
        let held = s.hold && s.frame >= s.total / 2;
        let f = if held { s.total / 2 } else { s.frame };
        let k = f as f64 / s.total as f64;
        let width = reg.tracks.width() as f64;
        let none = egui::Modifiers::NONE;
        let v1_y = self.rows.of_index(TrackKind::Video, 0).map(|r| reg.tracks.top() + r.y - self.scroll_y + r.h / 2.0).unwrap_or(reg.tracks.center().y);
        match s.kind {
            ScriptKind::ZoomSweep => {
                let (fit_pps, _) = geom::fit(cx.sequence().duration(), width as f32);
                let (lo, hi) = (fit_pps.ln(), (rate.fps() * 40.0).ln());
                let x = 0.5 - 0.5 * (k * std::f64::consts::TAU).cos();
                self.pps = (lo + (hi - lo) * x).exp();
                self.scroll = (cx.playhead.secs() - width / 2.0 / self.pps).max(0.0);
            }
            ScriptKind::Scroll => {
                let visible = width / self.pps;
                self.scroll = (k * (cx.sequence().duration().secs() - visible).max(0.0)).max(0.0);
            }
            ScriptKind::Move => {
                let map = TimeMap { x0: reg.tracks.left(), scroll: self.scroll, pps: self.pps };
                if s.origin.is_none() {
                    let p0 = pos2(reg.tracks.left() + reg.tracks.width() * 0.4, v1_y);
                    if let Hit::Item { item, .. } = self.hit(cx, &map, reg.tracks, p0) {
                        if !cx.selection.items.contains(&item) {
                            cx.selection.items = cx.project.expand_linked(cx.seq, &[item]);
                        }
                        self.start_move(cx, item, p0);
                        s.origin = Some(p0);
                    }
                } else if s.frame + 1 >= s.total && !s.hold {
                    self.drag = None;
                    self.snap_at = None;
                } else if let Some(p0) = s.origin {
                    let dx = ((f % 200) as f32) * 3.0;
                    let dy = if (f / 40) % 2 == 1 { -self.rows.of_index(TrackKind::Video, 0).map(|r| r.h).unwrap_or(50.0) } else { 0.0 };
                    self.update_drag(ui, cx, reg, p0 + vec2(dx, dy), none, rate);
                }
            }
            ScriptKind::Trim => {
                let map = TimeMap { x0: reg.tracks.left(), scroll: self.scroll, pps: self.pps };
                if s.origin.is_none() {
                    // A V1 clip whose tail is on screen.
                    let t = map.time(reg.tracks.left() + reg.tracks.width() * 0.5);
                    let target = cx.sequence().video_tracks.first().and_then(|tr| tr.item_at(t).map(|i| tr.items[i].clone()));
                    if let Some(it) = target {
                        let p0 = pos2(map.x(it.end()) - 2.0, v1_y);
                        self.start_live(cx, it.id, Live::Trim { edge: Edge::Tail, mode: TrimMode::Ripple }, p0, none);
                        s.origin = Some(p0);
                    }
                } else if s.frame + 1 >= s.total && !s.hold {
                    self.finish_drag(cx, reg, none, rate);
                    cx.history.undo(&mut cx.project);
                } else if let Some(p0) = s.origin {
                    let dx = -(((f % 90) as f32) * 2.0);
                    self.update_drag(ui, cx, reg, p0 + vec2(dx, 0.0), none, rate);
                }
            }
        }
        if !held {
            s.frame += 1;
        }
        self.script = Some(s);
    }
}
