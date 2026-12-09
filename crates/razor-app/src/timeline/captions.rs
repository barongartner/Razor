//! Caption lanes: each caption track of the sequence is drawn as its own lane above the video
//! tracks, with one block per cue. Click a cue to select it (Delete removes it), drag its body
//! to move it, drag an edge to trim it (both snap like clips and stop at the neighbouring
//! cues), and double-click to edit its text in place (Enter keeps, Escape cancels).
//! Double-clicking an empty part of a lane adds a cue there. Every change is one undo step,
//! applied on release; the drag itself previews like a clip move.

use super::*;
use crate::panels::captions::{MIN_CUE, insert_cue, remove_cue, set_cue_text, set_cue_times};
use eframe::egui::{Align2, CornerRadius, Painter, Stroke, StrokeKind};

/// Grab zone on a cue's edges, in pixels.
const CUE_EDGE_PX: f32 = 6.0;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CueZone {
    Body,
    Head,
    Tail,
}

#[derive(Clone, Debug)]
pub(super) struct CueDrag {
    track: CaptionTrackId,
    cue: CueId,
    zone: CueZone,
    origin_x: f32,
    start0: Time,
    end0: Time,
    /// Room between the neighbouring cues.
    lo: Time,
    hi: Time,
    /// Where it would land now.
    now: (Time, Time),
}

/// Inline text editing of one cue.
#[derive(Clone, Debug)]
pub(super) struct CueEdit {
    track: CaptionTrackId,
    cue: CueId,
    text: String,
    focus: bool,
}

fn track_mut(p: &mut Project, seq: SequenceId, id: CaptionTrackId) -> EditResult<&mut CaptionTrack> {
    p.seq_mut(seq)?.captions.iter_mut().find(|c| c.id == id).ok_or_else(|| EditError::NotFound(id.to_string()))
}

/// Text shown on a cue block: its lines joined.
fn one_line(text: &str) -> String {
    text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" / ")
}

impl TimelineView {
    /// Screen rect of a caption lane (unclipped).
    fn lane_rect(&self, reg: &Regions, lane: &layout::CapRow) -> Rect {
        Rect::from_min_size(pos2(reg.tracks.left(), reg.tracks.top() + lane.y - self.scroll_y), vec2(reg.tracks.width(), lane.h))
    }

    /// The cue block's rect inside its lane.
    fn cue_rect(lane: Rect, map: &TimeMap, start: Time, end: Time) -> Rect {
        Rect::from_min_max(pos2(map.x(start), lane.top() + 3.0), pos2(map.x(end).max(map.x(start) + 2.0), lane.bottom() - 3.0))
    }

    /// The cue under screen x on a caption track, and which part of it.
    pub fn cue_hit(&self, cx: &AppCtx, map: &TimeMap, track: CaptionTrackId, x: f32) -> Option<(CueId, CueZone)> {
        let c = cx.sequence().captions.iter().find(|c| c.id == track)?;
        let t = map.time(x);
        let i = c.cues.partition_point(|q| q.end <= t);
        let check = |q: &Cue| -> Option<CueZone> {
            let (x0, x1) = (map.x(q.start), map.x(q.end));
            let e = CUE_EDGE_PX.min((x1 - x0) / 3.0);
            if x >= x0 - CUE_EDGE_PX && x <= x0 + e {
                Some(CueZone::Head)
            } else if x >= x1 - e && x <= x1 + CUE_EDGE_PX {
                Some(CueZone::Tail)
            } else if x > x0 && x < x1 {
                Some(CueZone::Body)
            } else {
                None
            }
        };
        if let Some(q) = c.cues.get(i).filter(|q| q.start <= t) {
            if let Some(z) = check(q) {
                return Some((q.id, z));
            }
        }
        for j in [i.wrapping_sub(1), i] {
            if let Some(q) = c.cues.get(j) {
                if let Some(z @ (CueZone::Head | CueZone::Tail)) = check(q) {
                    return Some((q.id, z));
                }
            }
        }
        None
    }

    /// Select a cue (and its track); clips, transitions and markers drop out of the selection.
    pub fn select_cue(&mut self, cx: &mut AppCtx, track: CaptionTrackId, cue: Option<CueId>) {
        cx.selection.items.clear();
        cx.selection.transition = None;
        cx.selection.marker = None;
        cx.selection.caption_track = Some(track);
        cx.selection.cue = cue.map(|q| (track, q));
    }

    /// Lanes, cue picks, drags and the inline editor. Runs after `tracks_ui` so the lanes sit
    /// on top of the track area's own response.
    pub(super) fn captions_ui(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx, reg: &Regions, map: TimeMap, id: Id, rate: Rate) {
        let lanes = self.rows.captions.clone();
        let (ptr, press_origin, mods) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.press_origin(), i.modifiers));
        for lane in &lanes {
            let full = self.lane_rect(reg, lane);
            let r = full.intersect(reg.tracks);
            if r.height() < 2.0 || r.width() < 2.0 {
                continue;
            }
            let resp = ui.interact(r, id.with(("cap_lane", lane.track)), Sense::click_and_drag());
            if resp.hovered() && self.cue_drag.is_none() {
                if let Some(p) = ui.input(|i| i.pointer.hover_pos()) {
                    let icon = match self.cue_hit(cx, &map, lane.track, p.x) {
                        Some((_, CueZone::Head | CueZone::Tail)) => CursorIcon::ResizeColumn,
                        Some((_, CueZone::Body)) => CursorIcon::Grab,
                        None => CursorIcon::Default,
                    };
                    ui.ctx().set_cursor_icon(icon);
                }
            }
            if resp.drag_started_by(PointerButton::Primary) && self.cue_drag.is_none() {
                if let Some(p) = press_origin {
                    if let Some((cue, zone)) = self.cue_hit(cx, &map, lane.track, p.x) {
                        self.start_cue_drag(cx, lane.track, cue, zone, p.x);
                    }
                }
            }
            if self.cue_drag.as_ref().is_some_and(|d| d.track == lane.track) {
                if resp.dragged() || resp.drag_stopped() {
                    if let Some(p) = ptr {
                        self.update_cue_drag(cx, &map, p.x, mods, rate);
                    }
                }
                if resp.drag_stopped() {
                    self.finish_cue_drag(cx);
                }
            }
            if resp.clicked() {
                if let Some(p) = ptr {
                    let hit = self.cue_hit(cx, &map, lane.track, p.x).map(|h| h.0);
                    self.select_cue(cx, lane.track, hit);
                }
            }
            if resp.secondary_clicked() {
                if let Some(p) = ptr {
                    let hit = self.cue_hit(cx, &map, lane.track, p.x).map(|h| h.0);
                    if hit.is_some() {
                        self.select_cue(cx, lane.track, hit);
                    }
                    self.cue_ctx = Some((lane.track, hit, map.time(p.x).max(Time::ZERO).round_frame(rate)));
                }
            }
            if resp.double_clicked() {
                if let Some(p) = ptr {
                    match self.cue_hit(cx, &map, lane.track, p.x) {
                        Some((cue, _)) => self.start_cue_edit(cx, lane.track, cue),
                        None => {
                            let t = map.time(p.x).max(Time::ZERO).round_frame(rate);
                            self.add_cue_at(cx, lane.track, t);
                        }
                    }
                }
            }
            let track = lane.track;
            resp.context_menu(|ui| self.cue_menu(ui, cx, track));
        }
    }

    pub fn start_cue_drag(&mut self, cx: &mut AppCtx, track: CaptionTrackId, cue: CueId, zone: CueZone, x: f32) {
        let Some(c) = cx.sequence().captions.iter().find(|c| c.id == track) else { return };
        let Some(i) = c.cues.iter().position(|q| q.id == cue) else { return };
        let q = &c.cues[i];
        let lo = if i == 0 { Time::ZERO } else { c.cues[i - 1].end };
        let hi = c.cues.get(i + 1).map(|n| n.start).unwrap_or(Time::MAX);
        let d = CueDrag { track, cue, zone, origin_x: x, start0: q.start, end0: q.end, lo, hi, now: (q.start, q.end) };
        self.select_cue(cx, track, Some(cue));
        // Snap to clip edges, markers, in/out, the playhead and the other cues.
        self.build_snaps(cx, &[], true);
        for c in &cx.sequence().captions {
            for q in c.cues.iter().filter(|q| q.id != cue) {
                self.snaps.push(q.start);
                self.snaps.push(q.end);
            }
        }
        self.snaps.finish();
        self.cue_drag = Some(d);
    }

    pub fn update_cue_drag(&mut self, cx: &AppCtx, map: &TimeMap, x: f32, mods: egui::Modifiers, rate: Rate) {
        let Some(d) = self.cue_drag.as_mut() else { return };
        let _ = cx;
        let tol = map.dur(SNAP_PX);
        let snapping = self.snapping != mods.shift;
        let delta = map.dur(x - d.origin_x);
        self.snap_at = None;
        let len = d.end0 - d.start0;
        d.now = match d.zone {
            CueZone::Body => {
                let mut dt = (d.start0 + delta).round_frame(rate) - d.start0;
                if snapping {
                    if let Some((nd, at)) = self.snaps.snap_delta(&[d.start0, d.end0], dt, tol) {
                        dt = nd;
                        self.snap_at = Some(at);
                    }
                }
                let hi = if d.hi == Time::MAX { Time::MAX } else { d.hi - len };
                let s = (d.start0 + dt).clamp(d.lo, hi.max(d.lo));
                (s, s + len)
            }
            CueZone::Head => {
                let mut s = (d.start0 + delta).round_frame(rate);
                if snapping {
                    if let Some(p) = self.snaps.nearest(s, tol) {
                        s = p;
                        self.snap_at = Some(p);
                    }
                }
                (s.clamp(d.lo, d.end0 - MIN_CUE), d.end0)
            }
            CueZone::Tail => {
                let mut e = (d.end0 + delta).round_frame(rate);
                if snapping {
                    if let Some(p) = self.snaps.nearest(e, tol) {
                        e = p;
                        self.snap_at = Some(p);
                    }
                }
                (d.start0, e.clamp(d.start0 + MIN_CUE, d.hi))
            }
        };
    }

    pub fn finish_cue_drag(&mut self, cx: &mut AppCtx) {
        self.snap_at = None;
        let Some(d) = self.cue_drag.take() else { return };
        if d.now == (d.start0, d.end0) {
            return;
        }
        let seq = cx.seq;
        let label = if d.zone == CueZone::Body { "Move Caption" } else { "Trim Caption" };
        cx.edit(label, |p| set_cue_times(track_mut(p, seq, d.track)?, d.cue, d.now.0, d.now.1));
    }

    /// Double-click on an empty part of a lane: a two second cue (shortened to fit before the
    /// next one), opened for typing.
    pub fn add_cue_at(&mut self, cx: &mut AppCtx, track: CaptionTrackId, at: Time) {
        let seq = cx.seq;
        let made = cx.edit("Add Caption", |p| {
            let q: CueId = p.alloc();
            insert_cue(track_mut(p, seq, track)?, q, at, at + Time::from_secs(2.0), "Caption").map(|_| q)
        });
        if let Some(q) = made {
            self.select_cue(cx, track, Some(q));
            self.start_cue_edit(cx, track, q);
        }
    }

    pub fn start_cue_edit(&mut self, cx: &mut AppCtx, track: CaptionTrackId, cue: CueId) {
        let Some(q) = cx.sequence().captions.iter().find(|c| c.id == track).and_then(|c| c.cues.iter().find(|q| q.id == cue)) else { return };
        self.cue_edit = Some(CueEdit { track, cue, text: q.text.clone(), focus: true });
        self.select_cue(cx, track, Some(cue));
    }

    /// Keep the edited text as one undo step (nothing when unchanged or empty).
    pub fn commit_cue_edit(&mut self, cx: &mut AppCtx) {
        let Some(e) = self.cue_edit.take() else { return };
        let seq = cx.seq;
        let same = cx.sequence().captions.iter().find(|c| c.id == e.track).and_then(|c| c.cues.iter().find(|q| q.id == e.cue)).map(|q| q.text == e.text).unwrap_or(true);
        if same || e.text.trim().is_empty() {
            return;
        }
        cx.edit("Edit Caption", |p| set_cue_text(track_mut(p, seq, e.track)?, e.cue, e.text.trim()));
    }

    /// Script hook: type into the open editor.
    pub fn set_cue_edit_text(&mut self, text: &str) {
        if let Some(e) = self.cue_edit.as_mut() {
            e.text = text.to_string();
        }
    }

    pub fn cue_editing(&self) -> bool {
        self.cue_edit.is_some()
    }

    /// The inline text field over the cue being edited. Runs after the timeline is painted,
    /// or the lane paint would cover it.
    pub(super) fn cue_editor_ui(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx, reg: &Regions, map: &TimeMap) {
        let Some(e) = self.cue_edit.as_mut() else { return };
        let Some(lane) = self.rows.of_caption(e.track).copied() else {
            self.cue_edit = None;
            return;
        };
        let Some(q) = cx.sequence().captions.iter().find(|c| c.id == e.track).and_then(|c| c.cues.iter().find(|q| q.id == e.cue)) else {
            self.cue_edit = None;
            return;
        };
        let full = Rect::from_min_size(pos2(reg.tracks.left(), reg.tracks.top() + lane.y - self.scroll_y), vec2(reg.tracks.width(), lane.h));
        let block = Self::cue_rect(full, map, q.start, q.end);
        // At least wide enough to type in, kept inside the track area.
        let w = block.width().max(180.0).min(reg.tracks.width());
        let left = block.left().clamp(reg.tracks.left(), (reg.tracks.right() - w).max(reg.tracks.left()));
        let r = Rect::from_min_size(pos2(left, block.top() - 1.0), vec2(w, block.height() + 2.0));
        let edit_id = Id::unique(("cue_edit", e.cue));
        let resp = ui.put(r, egui::TextEdit::singleline(&mut e.text).id(edit_id).font(theme::body(12.0)).margin(egui::Margin::symmetric(4, 2)).vertical_align(egui::Align::Center).background_color(theme::BG1));
        ui.painter().rect_stroke(r, CornerRadius::same(3), Stroke::new(1.0, theme::ACCENT), StrokeKind::Outside);
        if e.focus {
            resp.request_focus();
            e.focus = false;
        }
        let (enter, escape) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
        if escape {
            self.cue_edit = None;
        } else if enter || resp.lost_focus() {
            self.commit_cue_edit(cx);
        }
    }

    fn cue_menu(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx, track: CaptionTrackId) {
        let seq = cx.seq;
        let (_, cue, at) = self.cue_ctx.unwrap_or((track, None, cx.playhead));
        let playhead = cx.playhead;
        if let Some(q) = cue {
            if ui.button("Edit Text").clicked() {
                self.start_cue_edit(cx, track, q);
                ui.close();
            }
            let inside = cx.sequence().captions.iter().find(|c| c.id == track).and_then(|c| c.cues.iter().find(|x| x.id == q)).map(|x| playhead > x.start && playhead < x.end).unwrap_or(false);
            if ui.add_enabled(inside, egui::Button::new("Split at Playhead")).clicked() {
                cx.edit("Split Caption", |p| p.split_cue(seq, track, q, playhead).map(|_| ()));
                ui.close();
            }
            let has_next = cx.sequence().captions.iter().find(|c| c.id == track).map(|c| c.cues.iter().position(|x| x.id == q).map(|i| i + 1 < c.cues.len()).unwrap_or(false)).unwrap_or(false);
            if ui.add_enabled(has_next, egui::Button::new("Merge with Next")).clicked() {
                cx.edit("Merge Captions", |p| p.merge_cues(seq, track, q).map(|_| ()));
                ui.close();
            }
            if ui.button("Delete").clicked() {
                cx.edit("Delete Caption", |p| remove_cue(track_mut(p, seq, track)?, q));
                ui.close();
            }
            ui.separator();
        } else if ui.button("Add Caption Here").clicked() {
            self.add_cue_at(cx, track, at);
            ui.close();
        }
        if ui.button("Add Caption at Playhead").clicked() {
            self.add_cue_at(cx, track, playhead.round_frame(cx.rate()));
            ui.close();
        }
        ui.separator();
        let enabled = cx.sequence().captions.iter().find(|c| c.id == track).map(|c| c.enabled).unwrap_or(true);
        if ui.button(if enabled { "Hide Captions" } else { "Show Captions" }).clicked() {
            cx.edit(if enabled { "Hide Captions" } else { "Show Captions" }, |p| track_mut(p, seq, track).map(|t| t.enabled = !enabled));
            ui.close();
        }
        if ui.button("Delete Caption Track").clicked() {
            cx.edit("Delete Caption Track", |p| {
                p.seq_mut(seq)?.captions.retain(|c| c.id != track);
                Ok(())
            });
            ui.close();
        }
    }

    /// Caption lane headers: the C1 chip and name pick the track, the eye shows or hides it.
    pub(super) fn caption_headers_ui(&mut self, ui: &mut egui::Ui, cx: &mut AppCtx, reg: &Regions, id: Id) {
        let seq = cx.seq;
        for lane in self.rows.captions.clone() {
            let rect = Rect::from_min_size(pos2(reg.headers.left(), reg.headers.top() + lane.y - self.scroll_y), vec2(HEADER_W, lane.h));
            if rect.bottom() < reg.headers.top() || rect.top() > reg.headers.bottom() {
                continue;
            }
            let eye = caption_eye_rect(rect);
            if eye.top() >= reg.headers.top() && eye.bottom() <= reg.headers.bottom() {
                let r = ui.interact(eye, id.with(("cap_eye", lane.track)), Sense::click()).on_hover_text("Show or hide these captions");
                if r.clicked() {
                    cx.edit("Toggle Captions", |p| track_mut(p, seq, lane.track).map(|t| t.enabled = !t.enabled));
                }
            }
            let body = Rect::from_min_max(rect.min, pos2(eye.left() - 2.0, rect.bottom())).intersect(reg.headers);
            if body.height() > 1.0 {
                let r = ui.interact(body, id.with(("cap_hdr", lane.track)), Sense::click());
                if r.clicked() {
                    self.select_cue(cx, lane.track, None);
                }
                let track = lane.track;
                r.context_menu(|ui| {
                    self.cue_ctx = Some((track, None, cx.playhead));
                    self.cue_menu(ui, cx, track)
                });
            }
        }
    }

    pub(super) fn paint_caption_headers(&self, p: &Painter, cx: &AppCtx, reg: &Regions) {
        let s = cx.sequence();
        for lane in &self.rows.captions {
            let rect = Rect::from_min_size(pos2(reg.headers.left(), reg.headers.top() + lane.y - self.scroll_y), vec2(HEADER_W, lane.h));
            if rect.bottom() < reg.headers.top() || rect.top() > reg.headers.bottom() {
                continue;
            }
            let Some(c) = s.captions.iter().find(|c| c.id == lane.track) else { continue };
            let picked = cx.selection.caption_track == Some(c.id);
            p.rect_filled(rect.shrink2(vec2(0.0, 0.5)), CornerRadius::ZERO, if picked { theme::BG3 } else { theme::BG2 });
            p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, theme::BG0));
            let chip = Rect::from_min_size(pos2(rect.left() + 5.0, rect.center().y - 9.0), vec2(26.0, 18.0));
            p.rect_filled(chip, CornerRadius::same(3), if picked { theme::CAPTION_CLIP } else { theme::BG3 });
            p.text(chip.center(), Align2::CENTER_CENTER, format!("C{}", lane.index + 1), theme::semibold(10.5), if picked { theme::TEXT_ON_CLIP } else { theme::TEXT_DIM });
            let eye = caption_eye_rect(rect);
            let hovered = p.ctx().input(|i| i.pointer.hover_pos()).map(|q| eye.contains(q)).unwrap_or(false);
            if hovered {
                p.rect_filled(eye, CornerRadius::same(3), theme::BG4);
            }
            icons::draw(p, eye.shrink(2.5), if c.enabled { Icon::Eye } else { Icon::EyeOff }, if c.enabled { theme::TEXT_DIM } else { theme::DANGER });
            let name = Rect::from_min_max(pos2(chip.right() + 6.0, rect.top()), pos2(eye.left() - 4.0, rect.bottom()));
            let label = if c.language.is_empty() { c.name.clone() } else { format!("{}  {}", c.name, c.language) };
            p.with_clip_rect(name.intersect(reg.headers)).text(pos2(name.left(), rect.center().y), Align2::LEFT_CENTER, label, theme::body(11.0), theme::TEXT_DIM);
        }
    }

    pub(super) fn paint_captions(&self, p: &Painter, cx: &AppCtx, reg: &Regions, map: TimeMap) {
        let s = cx.sequence();
        let t0 = map.time(reg.tracks.left() - 2.0);
        let t1 = map.time(reg.tracks.right() + 2.0);
        for lane in &self.rows.captions {
            let r = self.lane_rect(reg, lane);
            if r.bottom() < reg.tracks.top() || r.top() > reg.tracks.bottom() {
                continue;
            }
            let Some(c) = s.captions.iter().find(|c| c.id == lane.track) else { continue };
            p.rect_filled(r.shrink2(vec2(0.0, 0.5)), CornerRadius::ZERO, theme::LANE);
            p.hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, theme::LINE_SOFT));
            let drag = self.cue_drag.as_ref().filter(|d| d.track == c.id);
            let i0 = c.cues.partition_point(|q| q.end < t0);
            for q in c.cues[i0..].iter().take_while(|q| q.start <= t1) {
                let moving = drag.filter(|d| d.cue == q.id);
                if moving.is_some() {
                    // The original spot stays as an outline while the cue is dragged.
                    let orig = Self::cue_rect(r, &map, q.start, q.end);
                    p.rect_stroke(orig, CornerRadius::same(3), Stroke::new(1.0, theme::alpha(theme::CAPTION_CLIP_STRIP, 0.6)), StrokeKind::Inside);
                    continue;
                }
                self.paint_cue(p, reg, Self::cue_rect(r, &map, q.start, q.end), &q.text, cx.selection.cue == Some((c.id, q.id)), c.enabled);
            }
            if let Some(d) = drag {
                if let Some(q) = c.cues.iter().find(|q| q.id == d.cue) {
                    let g = Self::cue_rect(r, &map, d.now.0, d.now.1);
                    self.paint_cue(p, reg, g, &q.text, true, c.enabled);
                    let dt = if d.zone == CueZone::Tail { d.now.1 - d.end0 } else { d.now.0 - d.start0 };
                    let what = match d.zone {
                        CueZone::Body => "Move",
                        CueZone::Head => "In",
                        CueZone::Tail => "Out",
                    };
                    // Same tag as clip drags, just under the cue (the lane sits at the top).
                    let x = if d.zone == CueZone::Tail { g.right() } else { g.left() };
                    super::draw::drag_label(p, pos2(x.max(reg.tracks.left()) - 14.0, g.bottom() - 12.0), &format!("{what}  {}", geom::signed_timecode(dt, cx.rate())));
                }
            }
        }
        // A thin rule under the last caption lane so the lanes read as their own group.
        if let Some(last) = self.rows.captions.last() {
            let y = reg.tracks.top() + last.y + last.h - self.scroll_y;
            p.hline(reg.tracks.x_range(), y - 0.5, Stroke::new(1.0, theme::LINE));
        }
    }

    fn paint_cue(&self, p: &Painter, reg: &Regions, r: Rect, text: &str, selected: bool, enabled: bool) {
        let mut body = theme::CAPTION_CLIP;
        let mut strip = theme::CAPTION_CLIP_STRIP;
        if selected {
            body = theme::lighten(body, 0.10);
            strip = theme::lighten(strip, 0.10);
        }
        if !enabled {
            body = theme::alpha(body, 0.35);
            strip = theme::alpha(strip, 0.35);
        }
        let radius = CornerRadius::same(3);
        p.rect_filled(r, radius, body);
        // The lighter strip runs down the left edge (a cue is too short for a name strip).
        let s = Rect::from_min_max(r.min, pos2((r.left() + 3.0).min(r.right()), r.bottom()));
        p.rect_filled(s, CornerRadius { nw: 3, sw: 3, ne: 0, se: 0 }, strip);
        let vis = r.intersect(reg.tracks);
        if vis.width() > 14.0 {
            let x = r.left().max(reg.tracks.left()) + 6.0;
            let color = if enabled { theme::TEXT_ON_CLIP } else { theme::TEXT_FAINT };
            p.with_clip_rect(vis.shrink2(vec2(3.0, 0.0))).text(pos2(x, r.center().y), Align2::LEFT_CENTER, one_line(text), theme::body(11.0), color);
        }
        if selected {
            p.rect_stroke(r, radius, Stroke::new(2.0, theme::ACCENT), StrokeKind::Inside);
            p.rect_stroke(r.shrink(2.0), CornerRadius::same(2), Stroke::new(1.0, theme::BG0), StrokeKind::Inside);
        } else {
            p.rect_stroke(r, radius, Stroke::new(1.0, theme::darken(body, 0.45)), StrokeKind::Inside);
        }
    }
}

/// Shot script hooks: the same calls the mouse makes, at positions worked out from the last
/// frame's geometry.
impl TimelineView {
    /// The cue on caption track C`n` (1-based) under sequence time `t`.
    pub fn script_cue_at(&self, cx: &AppCtx, n: usize, t: Time) -> Option<(CaptionTrackId, CueId)> {
        let c = cx.sequence().captions.get(n.checked_sub(1)?)?;
        c.cues.iter().find(|q| t >= q.start && t < q.end).map(|q| (c.id, q.id))
    }

    /// Drag a cue's body or edge by `dt`. `finish` false leaves the drag open (a held drag
    /// for screenshots); `script_cue_drop` lets go.
    pub fn script_cue_drag(&mut self, cx: &mut AppCtx, track: CaptionTrackId, cue: CueId, zone: CueZone, dt: Time, finish: bool) {
        let Some(g) = self.last else { return };
        let Some(q) = cx.sequence().captions.iter().find(|c| c.id == track).and_then(|c| c.cues.iter().find(|q| q.id == cue)).cloned() else { return };
        let x0 = match zone {
            CueZone::Head => g.map.x(q.start),
            CueZone::Tail => g.map.x(q.end),
            CueZone::Body => (g.map.x(q.start) + g.map.x(q.end)) / 2.0,
        };
        self.start_cue_drag(cx, track, cue, zone, x0);
        let rate = cx.rate();
        self.update_cue_drag(cx, &g.map, x0 + g.map.px(dt), egui::Modifiers::NONE, rate);
        if finish {
            self.finish_cue_drag(cx);
        }
    }

    pub fn script_cue_drop(&mut self, cx: &mut AppCtx) {
        self.finish_cue_drag(cx);
    }
}

fn caption_eye_rect(rect: Rect) -> Rect {
    let h = 18.0f32.min(rect.height() - 4.0).max(10.0);
    Rect::from_min_size(pos2(rect.right() - 4.0 - 20.0, rect.center().y - h / 2.0), vec2(20.0, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: f64) -> Time {
        Time::from_secs(v)
    }

    /// A sequence with a caption track of cues at 1..3 and 5..6.
    fn cx() -> (AppCtx, CaptionTrackId, CueId, CueId) {
        let mut p = Project::new("t");
        let seq = p.active_sequence.unwrap();
        let t = p.add_caption_track(seq, "English", "en").unwrap();
        let a = p.add_cue(seq, t, s(1.0), s(3.0), "Hello there").unwrap();
        let b = p.add_cue(seq, t, s(5.0), s(6.0), "Second").unwrap();
        (AppCtx::new(p), t, a, b)
    }

    fn view(cx: &AppCtx) -> (TimelineView, TimeMap) {
        let mut v = TimelineView::default();
        v.rows.build(cx.sequence(), &v.heights);
        // 100 px per second from x = 0.
        (v, TimeMap { x0: 0.0, scroll: 0.0, pps: 100.0 })
    }

    fn cue(cx: &AppCtx, t: CaptionTrackId, q: CueId) -> (Time, Time, String) {
        let c = cx.sequence().captions.iter().find(|c| c.id == t).unwrap();
        let q = c.cues.iter().find(|x| x.id == q).unwrap();
        (q.start, q.end, q.text.clone())
    }

    #[test]
    fn hits_body_and_edges() {
        let (cx, t, a, b) = cx();
        let (v, map) = view(&cx);
        assert_eq!(v.cue_hit(&cx, &map, t, 200.0), Some((a, CueZone::Body)));
        assert_eq!(v.cue_hit(&cx, &map, t, 102.0), Some((a, CueZone::Head)));
        assert_eq!(v.cue_hit(&cx, &map, t, 298.0), Some((a, CueZone::Tail)));
        assert_eq!(v.cue_hit(&cx, &map, t, 550.0), Some((b, CueZone::Body)));
        assert_eq!(v.cue_hit(&cx, &map, t, 420.0), None);
    }

    #[test]
    fn move_stops_at_the_next_cue_and_undoes() {
        let (mut cx, t, a, _) = cx();
        let (mut v, map) = view(&cx);
        v.snapping = false;
        let rate = cx.rate();
        v.start_cue_drag(&mut cx, t, a, CueZone::Body, 200.0);
        assert_eq!(cx.selection.cue, Some((t, a)));
        v.update_cue_drag(&cx, &map, 300.0, egui::Modifiers::NONE, rate);
        v.finish_cue_drag(&mut cx);
        assert_eq!(cue(&cx, t, a).0, s(2.0));
        assert_eq!(cx.history.undo_label(), Some("Move Caption"));
        // Far right: held back by the cue at 5 s.
        v.start_cue_drag(&mut cx, t, a, CueZone::Body, 300.0);
        v.update_cue_drag(&cx, &map, 1300.0, egui::Modifiers::NONE, rate);
        v.finish_cue_drag(&mut cx);
        assert_eq!((cue(&cx, t, a).0, cue(&cx, t, a).1), (s(3.0), s(5.0)));
        cx.history.undo(&mut cx.project);
        cx.history.undo(&mut cx.project);
        assert_eq!(cue(&cx, t, a).0, s(1.0));
    }

    #[test]
    fn trims_and_snaps_to_the_playhead() {
        let (mut cx, t, a, _) = cx();
        let (mut v, map) = view(&cx);
        let rate = cx.rate();
        cx.playhead = s(3.5);
        v.start_cue_drag(&mut cx, t, a, CueZone::Tail, 300.0);
        v.update_cue_drag(&cx, &map, 347.0, egui::Modifiers::NONE, rate);
        assert_eq!(v.snap_at, Some(s(3.5)));
        v.finish_cue_drag(&mut cx);
        assert_eq!(cue(&cx, t, a).1, s(3.5));
        assert_eq!(cx.history.undo_label(), Some("Trim Caption"));
        v.start_cue_drag(&mut cx, t, a, CueZone::Head, 100.0);
        v.update_cue_drag(&cx, &map, 0.0, egui::Modifiers::NONE, rate);
        v.finish_cue_drag(&mut cx);
        assert_eq!(cue(&cx, t, a).0, s(0.0));
    }

    #[test]
    fn inline_edit_and_add() {
        let (mut cx, t, a, _) = cx();
        let (mut v, _) = view(&cx);
        v.start_cue_edit(&mut cx, t, a);
        v.set_cue_edit_text("Fixed text");
        v.commit_cue_edit(&mut cx);
        assert_eq!(cue(&cx, t, a).2, "Fixed text");
        assert_eq!(cx.history.undo_label(), Some("Edit Caption"));
        // Unchanged text makes no undo step.
        v.start_cue_edit(&mut cx, t, a);
        v.commit_cue_edit(&mut cx);
        assert_eq!(cx.history.undo_label(), Some("Edit Caption"));
        v.add_cue_at(&mut cx, t, s(3.5));
        let c = &cx.sequence().captions[0];
        assert_eq!(c.cues.len(), 3);
        assert_eq!((c.cues[1].start, c.cues[1].end), (s(3.5), s(5.0)), "stops at the next cue");
        assert!(v.cue_editing());
        // Delete key path.
        crate::timeline::edit::delete_selection(&mut cx, false);
        assert_eq!(cx.sequence().captions[0].cues.len(), 2);
    }
}
