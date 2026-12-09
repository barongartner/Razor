//! Effects browser: everything in the registry by group and section (`fx_catalog`), with
//! search and a preview thumbnail per effect, transition and generator (rendered by
//! `wire/previews.rs`; it plays while the pointer is over the row). Double-click applies to the
//! selection (effects onto the selected clips, transitions onto the nearest cut at the
//! playhead, generators as a new item at the playhead). Entries drag out as `EffectDrag`.
//! Shapes (rectangle, ellipse, line) sit with the generators; they aren't registry effects but
//! `ItemKind::Shape` items, so they carry their own `razor.shape.*` ids here.

use super::EffectDrag;
use super::fx_catalog::{self, Entry, Group, PREVIEW_FRAMES};
use super::hooks::Strip;
use super::style::{self, Icon, ROW_H};
use crate::ctx::{AppCtx, Command};
use crate::panel::Panel;
use eframe::egui::{self, Id, Sense, Ui, pos2, vec2};
use razor_core::registry::{self, EffectDescriptor, EffectKind};
use razor_core::*;

/// Shapes listed under Generators: (id, name, description).
pub const SHAPES: [(&str, &str, &str); 3] = [
    ("razor.shape.rect", "Rectangle", "A filled rectangle with optional stroke and rounded corners"),
    ("razor.shape.ellipse", "Ellipse", "A filled ellipse or circle with optional stroke"),
    ("razor.shape.line", "Line", "A straight line with a stroke color and width"),
];

/// The shape a `razor.shape.*` id makes, centered in the frame.
pub fn shape_for(kind: &str) -> Option<Shape> {
    let white = Rgba::WHITE;
    Some(match kind {
        "razor.shape.rect" => Shape { kind: ShapeKind::Rect { corner_radius: 0.0 }, rect: [0.35, 0.35, 0.3, 0.3], fill: Some(white), stroke: None },
        "razor.shape.ellipse" => Shape { kind: ShapeKind::Ellipse, rect: [0.35, 0.35, 0.3, 0.3], fill: Some(white), stroke: None },
        "razor.shape.line" => Shape { kind: ShapeKind::Line, rect: [0.3, 0.5, 0.4, 0.0], fill: None, stroke: Some((white, 8.0)) },
        _ => return None,
    })
}

/// Where an `EffectDrag` was dropped on the timeline.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum DropTarget {
    Item(ItemId),
    /// Empty track space or a cut: the track and the time under the pointer.
    Track { track: TrackId, at: Time },
}

#[derive(Default)]
pub struct EffectsBrowser {
    search: String,
    picked: Option<&'static str>,
}

/// Row height of entries with a preview thumbnail.
const THUMB_ROW_H: f32 = 32.0;
/// Thumbnail size in a row (16:9).
const THUMB: egui::Vec2 = egui::Vec2::new(48.0, 27.0);
/// Hover playback speed of a preview strip, frames per second.
const PREVIEW_FPS: f64 = 6.0;

/// Where a transition goes on a track, and what it costs.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Spot {
    /// The cut, or the clip head or tail.
    pub at: Time,
    pub align: TransitionAlign,
    pub duration: Time,
    /// How much of the transition has no media behind it and shows repeated (frozen) frames.
    pub repeated: Time,
}

/// Where a transition dropped near `at` goes on this track: the nearest cut (or clip head or
/// tail) and a length that fits the clips beside it. On a cut between two clips the alignment
/// follows the media handles: centered when both clips have media past the cut, starting at the
/// cut when only the outgoing clip does, ending at it when only the incoming one does, so a
/// transition uses real frames wherever the media has them (fewest repeated frames wins; ties
/// keep the longer length, then centered).
pub fn transition_spot(p: &Project, t: &Track, at: Time, want: Time) -> Option<Spot> {
    let edge = t.items.iter().flat_map(|i| [i.start, i.end()]).min_by_key(|e| ((*e - at).abs(), *e))?;
    let out = t.items.iter().find(|i| i.end() == edge);
    let inc = t.items.iter().find(|i| i.start == edge);
    match (out, inc) {
        (Some(o), Some(n)) => {
            let tail = p.handles(o).1;
            let head = p.handles(n).0;
            let short = |need: Time, have: Time| if have >= need { Time::ZERO } else { need - have };
            let center = {
                let d = want.min(Time(2 * o.duration.min(n.duration).0));
                let half = Time(d.0 / 2);
                (TransitionAlign::Center, d, short(half, tail) + short(d - half, head))
            };
            let start = {
                let d = want.min(n.duration);
                (TransitionAlign::StartAtCut, d, short(d, tail))
            };
            let end = {
                let d = want.min(o.duration);
                (TransitionAlign::EndAtCut, d, short(d, head))
            };
            let best = [center, start, end].into_iter().enumerate().min_by_key(|(i, (_, d, rep))| (*rep, std::cmp::Reverse(*d), *i)).map(|(_, x)| x)?;
            Some(Spot { at: edge, align: best.0, duration: best.1, repeated: best.2 })
        }
        // A clip's head or tail with nothing beside it fades from or to what's below.
        (None, Some(n)) => Some(Spot { at: edge, align: TransitionAlign::StartAtCut, duration: want.min(n.duration), repeated: Time::ZERO }),
        (Some(o), None) => Some(Spot { at: edge, align: TransitionAlign::EndAtCut, duration: want.min(o.duration), repeated: Time::ZERO }),
        (None, None) => None,
    }
}

/// Status line after placing transitions: say when there wasn't enough media.
fn transition_note(name: &str, spots: &[Spot], rate: Rate) -> Option<String> {
    let worst = spots.iter().map(|s| s.repeated).max()?;
    if worst <= Time::ZERO {
        return None;
    }
    let frames = worst.frame_round(rate).max(1);
    Some(format!("{name}: not enough media past the cut, {frames} frame{} repeat", if frames == 1 { "" } else { "s" }))
}

/// A generator item ready to place.
pub fn generator_item(p: &Project, kind: &str, at: Time, duration: Time) -> Option<Item> {
    let d = registry::get(kind)?;
    let g = p.new_effect(kind)?;
    Some(Item {
        id: p.alloc(),
        name: d.name.to_string(),
        start: at,
        duration,
        kind: ItemKind::Generator(g),
        effects: p.intrinsic_effects(true, false),
        enabled: true,
        link: None,
        group: None,
        label: Label::None,
        markers: vec![],
    })
}

/// First video track (from `from_index` up) with room for `range`; a new top track if none.
fn free_video_track(p: &mut Project, seq: SequenceId, from_index: usize, range: TimeRange) -> EditResult<TrackId> {
    let s = p.seq(seq)?;
    for t in s.video_tracks.iter().skip(from_index) {
        if !t.locked && !t.items.iter().any(|i| i.range().overlaps(range)) {
            return Ok(t.id);
        }
    }
    p.add_track(seq, TrackKind::Video, None)
}

/// Apply a registry entry to a drop target. Returns false (and says why in the status bar)
/// when it doesn't fit there.
pub fn drop_effect(cx: &mut AppCtx, kind: &str, target: DropTarget) -> bool {
    if let Some(shape) = shape_for(kind) {
        return drop_shape(cx, shape, target);
    }
    let Some(d) = registry::get(kind) else { return false };
    let seq = cx.seq;
    let playhead = cx.playhead;
    let Some(s) = cx.project.sequence(seq) else { return false };
    let rate = s.settings.rate;
    let want = fx_catalog::transition_length(kind, rate);
    let res = match (d.kind, target) {
        (EffectKind::Video | EffectKind::Audio, DropTarget::Item(item)) => {
            let ok = s.track_of(item).map(|t| matches!((t.kind, d.kind), (TrackKind::Video, EffectKind::Video) | (TrackKind::Audio, EffectKind::Audio))).unwrap_or(false);
            if !ok {
                cx.commands.push(Command::Status(format!("{} goes on {} clips", d.name, if d.kind == EffectKind::Video { "video" } else { "audio" })));
                return false;
            }
            cx.edit(&format!("Add {}", d.name), |p| p.add_effect(seq, item, kind, None).map(|_| ()))
        }
        (EffectKind::Transition | EffectKind::AudioTransition, DropTarget::Track { .. } | DropTarget::Item(_)) => {
            // On an item: the edge nearer the playhead. On a track: the edge nearest the drop.
            let (track, at) = match target {
                DropTarget::Track { track, at } => (track, at),
                DropTarget::Item(item) => {
                    let Some(it) = s.item(item) else { return false };
                    let near = if (playhead - it.start).abs() <= (playhead - it.end()).abs() { it.start } else { it.end() };
                    (s.track_of(item).map(|t| t.id).unwrap_or(TrackId(0)), near)
                }
            };
            let Some(t) = s.track(track) else { return false };
            let want_track = if d.kind == EffectKind::Transition { TrackKind::Video } else { TrackKind::Audio };
            if t.kind != want_track {
                cx.commands.push(Command::Status(format!("{} goes on {} tracks", d.name, if want_track == TrackKind::Video { "video" } else { "audio" })));
                return false;
            }
            let Some(spot) = transition_spot(&cx.project, t, at, want) else {
                cx.commands.push(Command::Status(format!("No clip on this track for {}", d.name)));
                return false;
            };
            let note = transition_note(d.name, &[spot], rate);
            let r = cx.edit(&format!("Add {}", d.name), |p| p.add_transition(seq, track, spot.at, kind, spot.duration, spot.align).map(|_| ()));
            if let (Some(_), Some(n)) = (&r, note) {
                cx.commands.push(Command::Status(n));
            }
            r
        }
        (EffectKind::Generator, target) => {
            let (from, at) = match target {
                DropTarget::Track { track, at } => (s.video_tracks.iter().position(|t| t.id == track).unwrap_or(0), at),
                DropTarget::Item(item) => (s.video_tracks.iter().position(|t| t.items.iter().any(|i| i.id == item)).map(|i| i + 1).unwrap_or(0), playhead),
            };
            let dur = cx.project.default_still_duration();
            cx.edit(&format!("Add {}", d.name), |p| {
                let tr = free_video_track(p, seq, from, TimeRange::at(at, dur))?;
                let it = generator_item(p, kind, at, dur).ok_or_else(|| EditError::NotFound(kind.to_string()))?;
                p.place_item(seq, tr, it, ops::PlaceMode::Overwrite).map(|_| ())
            })
        }
        _ => None,
    };
    res.is_some()
}

/// A shape as a new item: on the dropped track (or the first above it with room) at the drop
/// time, or above a clip it was dropped on at the playhead. Selected so the inspector shows it.
fn drop_shape(cx: &mut AppCtx, shape: Shape, target: DropTarget) -> bool {
    let seq = cx.seq;
    let playhead = cx.playhead;
    let Some(s) = cx.project.sequence(seq) else { return false };
    let (from, at) = match target {
        DropTarget::Track { track, at } => (s.video_tracks.iter().position(|t| t.id == track).unwrap_or(0), at),
        DropTarget::Item(item) => (s.video_tracks.iter().position(|t| t.items.iter().any(|i| i.id == item)).map(|i| i + 1).unwrap_or(0), playhead),
    };
    let dur = cx.project.default_still_duration();
    let label = match shape.kind {
        ShapeKind::Rect { .. } => "Add Rectangle",
        ShapeKind::Ellipse => "Add Ellipse",
        ShapeKind::Line => "Add Line",
    };
    let made = cx.edit(label, |p| {
        let tr = free_video_track(p, seq, from, TimeRange::at(at, dur))?;
        p.add_shape(seq, tr, at, dur, shape)
    });
    if let Some(id) = made {
        cx.selection.items = vec![id];
        cx.selection.effect = None;
    }
    made.is_some()
}

/// Double-click on a shape: a new shape item at the playhead.
fn apply_shape(cx: &mut AppCtx, shape: Shape) {
    let Some(s) = cx.project.sequence(cx.seq) else { return };
    let track = s.video_tracks.first().map(|t| t.id).unwrap_or(TrackId(0));
    drop_shape(cx, shape, DropTarget::Track { track, at: cx.playhead });
}

/// Double-click in the browser: apply to whatever is selected.
fn apply_to_selection(cx: &mut AppCtx, d: &'static EffectDescriptor) {
    let seq = cx.seq;
    let Some(s) = cx.project.sequence(seq) else { return };
    let playhead = cx.playhead;
    match d.kind {
        EffectKind::Video | EffectKind::Audio => {
            let want = if d.kind == EffectKind::Video { TrackKind::Video } else { TrackKind::Audio };
            let items: Vec<ItemId> = cx.selection.items.iter().copied().filter(|i| s.track_of(*i).map(|t| t.kind == want).unwrap_or(false)).collect();
            if items.is_empty() {
                cx.commands.push(Command::Status(format!("Select {} clips to add {}", if want == TrackKind::Video { "video" } else { "audio" }, d.name)));
                return;
            }
            cx.edit(&format!("Add {}", d.name), |p| {
                for i in &items {
                    p.add_effect(seq, *i, d.id, None)?;
                }
                Ok(())
            });
        }
        EffectKind::Transition | EffectKind::AudioTransition => {
            let want = if d.kind == EffectKind::Transition { TrackKind::Video } else { TrackKind::Audio };
            let rate = s.settings.rate;
            let len = fx_catalog::transition_length(d.id, rate);
            // Tracks of the selected clips, else targeted tracks, else the first track.
            let mut tracks: Vec<TrackId> = cx.selection.items.iter().filter_map(|i| s.track_of(*i)).filter(|t| t.kind == want).map(|t| t.id).collect();
            if tracks.is_empty() {
                tracks = s.tracks().filter(|t| t.kind == want && t.target).map(|t| t.id).collect();
            }
            if tracks.is_empty() {
                tracks = s.tracks().filter(|t| t.kind == want).take(1).map(|t| t.id).collect();
            }
            tracks.dedup();
            let spots: Vec<(TrackId, Spot)> = tracks.iter().filter_map(|id| s.track(*id).filter(|t| !t.locked).and_then(|t| transition_spot(&cx.project, t, playhead, len)).map(|sp| (*id, sp))).collect();
            if spots.is_empty() {
                cx.commands.push(Command::Status(format!("No cut near the playhead for {}", d.name)));
                return;
            }
            let note = transition_note(d.name, &spots.iter().map(|x| x.1).collect::<Vec<_>>(), rate);
            let ok = cx.edit(&format!("Add {}", d.name), |p| {
                for (t, sp) in &spots {
                    p.add_transition(seq, *t, sp.at, d.id, sp.duration, sp.align)?;
                }
                Ok(())
            });
            if let (Some(_), Some(n)) = (ok, note) {
                cx.commands.push(Command::Status(n));
            }
        }
        EffectKind::Generator => {
            drop_effect(cx, d.id, DropTarget::Track { track: s.video_tracks.first().map(|t| t.id).unwrap_or(TrackId(0)), at: playhead });
        }
    }
}

/// Draw one frame of a preview strip into `rect`. Returns false when there's no picture yet.
fn paint_strip(ui: &Ui, rect: egui::Rect, strip: Strip, frame: u32) -> bool {
    let p = ui.painter();
    match strip {
        Strip::Ready { texture, frames } => {
            let n = frames.max(1) as f32;
            let i = (frame % frames.max(1)) as f32;
            let uv = egui::Rect::from_min_max(pos2(i / n, 0.0), pos2((i + 1.0) / n, 1.0));
            p.image(texture, rect, uv, egui::Color32::WHITE);
            true
        }
        Strip::Pending => {
            p.rect_filled(rect, 2.0, style::hover_fill(ui));
            false
        }
        Strip::Unavailable => {
            p.rect_filled(rect, 2.0, style::hover_fill(ui).gamma_multiply(0.6));
            false
        }
    }
}

fn matches_search(d: &EffectDescriptor, e: &Entry, q: &str) -> bool {
    q.is_empty() || style::contains_ci(d.name, q) || style::contains_ci(d.description, q) || style::contains_ci(d.id, q) || style::contains_ci(e.section, q)
}

impl Panel for EffectsBrowser {
    fn title(&self) -> &str {
        "Effects"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        let mut apply: Option<&'static EffectDescriptor> = None;
        let mut apply_shape_id: Option<&'static str> = None;
        style::toolbar(ui, |ui| {
            let (r, _) = ui.allocate_exact_size(vec2(16.0, ROW_H), Sense::hover());
            style::paint_icon(ui.painter(), r, Icon::Search, style::dim(ui));
            ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Search effects, transitions, generators").font(style::small()).desired_width(ui.available_width() - 4.0));
        });
        let previews = cx.panels.hooks.previews.as_deref();
        let now = ui.input(|i| i.time);
        let playing_frame = ((now * PREVIEW_FPS) as u64 % PREVIEW_FRAMES as u64) as u32;
        let still_frame = PREVIEW_FRAMES / 2;
        let mut animating = false;
        let footer_h = 46.0;
        let list_h = (ui.available_height() - footer_h).max(60.0);
        let all = fx_catalog::browser_order();
        egui::ScrollArea::vertical().max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (gi, group) in Group::ALL.iter().enumerate() {
                let entries: Vec<&(&'static EffectDescriptor, Entry)> = all.iter().filter(|(d, e)| e.group == *group && matches_search(d, e, &self.search)).collect();
                if entries.is_empty() && !self.search.is_empty() {
                    continue;
                }
                let id = Id::unique(("fx_group", gi));
                let (open, _) = style::section(ui, id, &format!("{}  ({})", group.name(), entries.len()), self.search.is_empty() || !entries.is_empty(), |_| {});
                if !open {
                    continue;
                }
                if entries.is_empty() {
                    ui.label(egui::RichText::new("    None registered yet").font(style::small()).color(style::dim(ui)));
                }
                let mut last_section = None;
                for (d, e) in entries {
                    let d: &'static EffectDescriptor = d;
                    if last_section != Some(e.section) {
                        last_section = Some(e.section);
                        ui.add_space(3.0);
                        ui.label(egui::RichText::new(format!("   {}", e.section)).font(egui::FontId::proportional(10.0)).color(style::dim(ui)));
                        ui.add_space(1.0);
                    }
                    let thumb = e.preview != fx_catalog::Preview::None;
                    let row_h = if thumb { THUMB_ROW_H } else { ROW_H };
                    let picked = self.picked == Some(d.id);
                    // One click-and-drag response (like the media bin): egui's dnd_drag_source
                    // lays a drag-only area over the row that ate every click and double-click.
                    let resp = {
                        {
                            let w = ui.available_width();
                            let (rect, resp) = ui.allocate_exact_size(vec2(w, row_h), Sense::click_and_drag());
                            if resp.drag_started() {
                                resp.dnd_set_drag_payload(EffectDrag { kind: d.id, effect_kind: d.kind });
                            }
                            if resp.dragged() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                            }
                            let hovered = resp.hovered();
                            if picked {
                                ui.painter().rect_filled(rect, 2.0, style::selected_fill(ui).gamma_multiply(0.5));
                            } else if hovered {
                                ui.painter().rect_filled(rect, 2.0, style::hover_fill(ui));
                            }
                            let text_x = if thumb {
                                let r = egui::Rect::from_min_size(pos2(rect.left() + 8.0, rect.center().y - THUMB.y / 2.0), THUMB);
                                if ui.is_rect_visible(r) {
                                    let strip = previews.map(|p| p.preview(d.id)).unwrap_or(Strip::Unavailable);
                                    let frame = if hovered { playing_frame } else { still_frame };
                                    if !paint_strip(ui, r, strip, frame) {
                                        let icon = match d.kind {
                                            EffectKind::Transition | EffectKind::AudioTransition => Icon::Transition,
                                            EffectKind::Generator => Icon::Generator,
                                            _ => Icon::Fx,
                                        };
                                        style::paint_icon(ui.painter(), egui::Rect::from_center_size(r.center(), vec2(14.0, 14.0)), icon, style::dim(ui));
                                    } else if hovered {
                                        animating = true;
                                    }
                                }
                                r.right() + 8.0
                            } else {
                                let icon = match d.kind {
                                    EffectKind::Video | EffectKind::Audio => Icon::Fx,
                                    EffectKind::Transition | EffectKind::AudioTransition => Icon::Transition,
                                    EffectKind::Generator => Icon::Generator,
                                };
                                style::paint_icon(ui.painter(), egui::Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(14.0, 14.0)), icon, style::dim(ui));
                                rect.left() + 30.0
                            };
                            let p = ui.painter();
                            p.text(pos2(text_x, rect.center().y), egui::Align2::LEFT_CENTER, d.name, style::body(), style::text(ui));
                            if d.needs_analysis {
                                p.text(pos2(rect.right() - 4.0, rect.center().y), egui::Align2::RIGHT_CENTER, "helper", style::small(), style::dim(ui));
                            }
                            resp
                        }
                    };
                    let resp = resp.on_hover_text(d.description);
                    if resp.clicked() {
                        self.picked = Some(d.id);
                    }
                    if resp.double_clicked() {
                        apply = Some(d);
                    }
                }
                if *group == Group::Generators {
                    let s = &self.search;
                    let shapes: Vec<_> = SHAPES.iter().filter(|(id, name, desc)| s.is_empty() || style::contains_ci(name, s) || style::contains_ci(desc, s) || style::contains_ci(id, s) || style::contains_ci("shape", s)).collect();
                    if !shapes.is_empty() {
                        ui.add_space(3.0);
                        ui.label(egui::RichText::new("   Shapes").font(egui::FontId::proportional(10.0)).color(style::dim(ui)));
                        ui.add_space(1.0);
                    }
                    for &&(id, name, desc) in &shapes {
                        let w = ui.available_width();
                        let (rect, resp) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::click_and_drag());
                        if resp.drag_started() {
                            resp.dnd_set_drag_payload(EffectDrag { kind: id, effect_kind: EffectKind::Generator });
                        }
                        if resp.dragged() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        }
                        if self.picked == Some(id) {
                            ui.painter().rect_filled(rect, 2.0, style::selected_fill(ui).gamma_multiply(0.5));
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, 2.0, style::hover_fill(ui));
                        }
                        style::paint_icon(ui.painter(), egui::Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(14.0, 14.0)), Icon::Generator, style::dim(ui));
                        ui.painter().text(pos2(rect.left() + 30.0, rect.center().y), egui::Align2::LEFT_CENTER, name, style::body(), style::text(ui));
                        let resp = resp.on_hover_text(desc);
                        if resp.clicked() {
                            self.picked = Some(id);
                        }
                        if resp.double_clicked() {
                            apply_shape_id = Some(id);
                        }
                    }
                }
                ui.add_space(3.0);
            }
        });
        if animating {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(1.0 / PREVIEW_FPS));
        }
        // Footer: what the picked entry does.
        style::rule(ui);
        if let Some((_, name, desc)) = self.picked.and_then(|p| SHAPES.iter().find(|s| s.0 == p)) {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(*name).font(style::small()).strong());
                ui.label(egui::RichText::new(*desc).font(style::small()).color(style::dim(ui)));
            });
        } else if let Some(d) = self.picked.and_then(registry::get) {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(d.name).font(style::small()).strong());
                if fx_catalog::entry(d.id).and_then(|e| e.default_secs).is_some() {
                    let rate = cx.rate();
                    let t = fx_catalog::transition_length(d.id, rate);
                    ui.label(egui::RichText::new(format!("{} frames", t.frame_round(rate))).font(style::small()).color(style::dim(ui)));
                }
                ui.label(egui::RichText::new(d.description).font(style::small()).color(style::dim(ui)));
            });
        } else {
            ui.label(egui::RichText::new("Double-click to apply to the selection, or drag onto the timeline.").font(style::small()).color(style::dim(ui)));
        }
        if let Some(d) = apply {
            apply_to_selection(cx, d);
        }
        if let Some(shape) = apply_shape_id.and_then(shape_for) {
            apply_shape(cx, shape);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track_with(items: &[(f64, f64)]) -> Track {
        let mut t = Track::new(TrackId(1), TrackKind::Video, "V1");
        for (n, (s, d)) in items.iter().enumerate() {
            t.items.push(Item {
                id: ItemId(10 + n as u64),
                name: String::new(),
                start: Time::from_secs(*s),
                duration: Time::from_secs(*d),
                kind: ItemKind::Adjustment,
                effects: vec![],
                enabled: true,
                link: None,
                group: None,
                label: Label::None,
                markers: vec![],
            });
        }
        t
    }

    fn spot(t: &Track, at: f64, want: Time) -> Option<(Time, TransitionAlign, Time)> {
        transition_spot(&Project::new("t"), t, Time::from_secs(at), want).map(|s| (s.at, s.align, s.duration))
    }

    #[test]
    fn shapes_drop_as_selected_shape_items() {
        let mut cx = AppCtx::new(Project::new("t"));
        let v1 = cx.sequence().video_tracks[0].id;
        for (id, want) in [("razor.shape.rect", "Rectangle"), ("razor.shape.ellipse", "Ellipse"), ("razor.shape.line", "Line")] {
            assert!(drop_effect(&mut cx, id, DropTarget::Track { track: v1, at: Time::ZERO }), "{id}");
            let it = cx.sequence().item(cx.selection.items[0]).unwrap();
            assert_eq!(it.name, want);
            assert!(matches!(it.kind, ItemKind::Shape(_)));
            assert!(it.effects.iter().any(|e| e.kind == "razor.transform"), "shapes get the usual transform");
            assert_eq!(cx.history.undo_label(), Some(format!("Add {want}").as_str()));
        }
        // Three shapes at the same time stack on three tracks.
        assert_eq!(cx.sequence().video_tracks.iter().filter(|t| !t.items.is_empty()).count(), 3);
        assert!(matches!(shape_for("razor.shape.line").unwrap().kind, ShapeKind::Line));
        assert!(SHAPES.iter().any(|s| s.0 == "razor.shape.ellipse"));
    }

    #[test]
    fn transitions_find_the_nearest_cut() {
        let t = track_with(&[(0.0, 4.0), (4.0, 0.6), (10.0, 3.0)]);
        let one = Time::from_secs(1.0);
        // Between clips 1 and 2: centered, limited by the 0.6 s clip.
        let (at, align, d) = spot(&t, 3.8, one).unwrap();
        assert_eq!((at, align), (Time::from_secs(4.0), TransitionAlign::Center));
        assert_eq!(d, one, "2 x 0.6 s is room for a full second");
        // Head of the clip after a gap: starts at the cut.
        let (at, align, d) = spot(&t, 9.0, one).unwrap();
        assert_eq!((at, align, d), (Time::from_secs(10.0), TransitionAlign::StartAtCut, one));
        // Tail of the last clip.
        let (at, align, _) = spot(&t, 20.0, one).unwrap();
        assert_eq!((at, align), (Time::from_secs(13.0), TransitionAlign::EndAtCut));
        // Tail of the short clip (nothing after it until 10 s): limited to its 0.6 s.
        let (at, align, d) = spot(&t, 4.7, Time::from_secs(3.0)).unwrap();
        assert_eq!((at, align, d), (Time::from_secs(4.6), TransitionAlign::EndAtCut, Time::from_secs(0.6)));
        assert!(spot(&track_with(&[]), 0.0, one).is_none());
    }

    /// Fake 10 s video media in `p`.
    fn media(p: &mut Project) -> MediaId {
        let id: MediaId = p.alloc();
        p.media.push(MediaItem {
            id,
            path: format!("/nowhere/{id}.mp4"),
            name: "clip".into(),
            bin: None,
            info: MediaInfo {
                kind: MediaKind::Video,
                duration: Time::from_secs(10.0),
                video: Some(VideoInfo { width: 1920, height: 1080, rate: Rate::FPS_30, ..Default::default() }),
                audio: vec![],
                container: "mp4".into(),
                creation_time: None,
                timecode: None,
                file_size: 0,
            },
            proxy: None,
            label: Label::None,
            rating: Rating::None,
            notes: String::new(),
            analysis: Default::default(),
            offline: false,
            markers: vec![],
            audio_role: None,
        });
        id
    }

    /// Two clips of 10 s media cut together at 4 s on V1: the first uses source `a_in` for 4 s,
    /// the second source `b_in` for 4 s.
    fn cut(a_in: f64, b_in: f64) -> (AppCtx, TrackId) {
        let mut cx = AppCtx::new(Project::new("t"));
        let seq = cx.seq;
        let v1 = cx.sequence().video_tracks[0].id;
        for (at, sin) in [(0.0, a_in), (4.0, b_in)] {
            let m = media(&mut cx.project);
            let src = TimeRange::at(Time::from_secs(sin), Time::from_secs(4.0));
            cx.edit("add", |p| p.add_clip(seq, m, Some(src), Time::from_secs(at), Some(v1), None, ops::PlaceMode::Overwrite)).unwrap();
        }
        (cx, v1)
    }

    #[test]
    fn transitions_follow_the_media_handles() {
        let one = Time::from_secs(1.0);
        let at = |cx: &AppCtx, v1: TrackId| transition_spot(&cx.project, cx.sequence().track(v1).unwrap(), Time::from_secs(4.0), one).unwrap();
        // Media on both sides of the cut: centered, nothing repeats.
        let (cx, v1) = cut(2.0, 2.0);
        let s = at(&cx, v1);
        assert_eq!((s.align, s.duration, s.repeated), (TransitionAlign::Center, one, Time::ZERO));
        // Outgoing clip runs to the end of its media, incoming has 2 s before its in point:
        // the transition ends at the cut.
        let (cx, v1) = cut(6.0, 2.0);
        let s = at(&cx, v1);
        assert_eq!((s.align, s.repeated), (TransitionAlign::EndAtCut, Time::ZERO));
        // Incoming clip starts at the top of its media, outgoing has room after: starts at the cut.
        let (cx, v1) = cut(2.0, 0.0);
        let s = at(&cx, v1);
        assert_eq!((s.align, s.repeated), (TransitionAlign::StartAtCut, Time::ZERO));
        // No handles either side: centered, and the repeated frames are reported.
        let (cx, v1) = cut(6.0, 0.0);
        let s = at(&cx, v1);
        assert_eq!((s.align, s.repeated), (TransitionAlign::Center, one));
        assert!(transition_note("Cross Dissolve", &[s], Rate::FPS_30).unwrap().contains("30 frames repeat"));
        // Half a second of handle each side: centered still repeats least.
        let (cx, v1) = cut(5.5, 0.5);
        let s = at(&cx, v1);
        assert_eq!((s.align, s.repeated), (TransitionAlign::Center, Time::ZERO));
    }

    #[test]
    fn transition_drops_use_their_own_default_length() {
        let (mut cx, v1) = cut(2.0, 2.0);
        assert!(drop_effect(&mut cx, "razor.extra_transition.whip_pan", DropTarget::Track { track: v1, at: Time::from_secs(4.2) }));
        let t = &cx.sequence().video_tracks[0].transitions[0];
        assert_eq!((t.kind.as_str(), t.at, t.align), ("razor.extra_transition.whip_pan", Time::from_secs(4.0), TransitionAlign::Center));
        assert_eq!(t.duration, Time::from_frames(9, Rate::FPS_30));
        // An audio crossfade won't go on a video track.
        assert!(!drop_effect(&mut cx, "razor.transition.audio_crossfade", DropTarget::Track { track: v1, at: Time::from_secs(4.0) }));
    }

    #[test]
    fn generator_lands_on_a_free_track() {
        let mut cx = AppCtx::new(Project::new("t"));
        let seq = cx.seq;
        let v1 = cx.sequence().video_tracks[0].id;
        assert!(drop_effect(&mut cx, "razor.gen.solid", DropTarget::Track { track: v1, at: Time::ZERO }));
        assert!(drop_effect(&mut cx, "razor.gen.solid", DropTarget::Track { track: v1, at: Time::from_secs(1.0) }));
        let s = cx.project.sequence(seq).unwrap();
        assert_eq!(s.video_tracks[0].items.len(), 1);
        assert_eq!(s.video_tracks[1].items.len(), 1, "second one goes up a track instead of overwriting");
        assert_eq!(cx.history.undo_labels().count(), 2);
    }

    #[test]
    fn transition_drop_adds_on_cut() {
        let mut cx = AppCtx::new(Project::new("t"));
        let seq = cx.seq;
        let v1 = cx.sequence().video_tracks[0].id;
        for at in [0.0, 5.0] {
            let it = generator_item(&cx.project, "razor.gen.solid", Time::from_secs(at), Time::from_secs(5.0)).unwrap();
            cx.edit("add", |p| p.place_item(seq, v1, it, ops::PlaceMode::Overwrite)).unwrap();
        }
        assert!(drop_effect(&mut cx, "razor.transition.cross_dissolve", DropTarget::Track { track: v1, at: Time::from_secs(4.5) }));
        let t = &cx.sequence().video_tracks[0];
        assert_eq!(t.transitions.len(), 1);
        assert_eq!(t.transitions[0].at, Time::from_secs(5.0));
        assert_eq!(t.transitions[0].align, TransitionAlign::Center);
        assert_eq!(t.transitions[0].duration, Time::from_secs(1.0));
        let first = t.items[0].id;
        // An audio effect won't go on a video clip.
        assert!(!drop_effect(&mut cx, "razor.audio.gain", DropTarget::Item(first)));
    }
}
