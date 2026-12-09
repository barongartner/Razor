//! Effects browser: everything in the registry by category, with search. Double-click applies
//! to the selection (effects onto the selected clips, transitions onto the nearest cut at the
//! playhead, generators as a new item at the playhead). Entries drag out as `EffectDrag`.
//! Shapes (rectangle, ellipse, line) sit with the generators; they aren't registry effects but
//! `ItemKind::Shape` items, so they carry their own `razor.shape.*` ids here.

use super::style::{self, Icon, ROW_H};
use super::{DEFAULT_TRANSITION, EffectDrag};
use crate::ctx::{AppCtx, Command};
use crate::panel::Panel;
use eframe::egui::{self, Id, Sense, Ui, pos2, vec2};
use razor_core::registry::{self, Category, EffectDescriptor, EffectKind};
use razor_core::*;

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

/// Groups shown in the browser, in order.
const GROUPS: [(&str, EffectKind, Option<Category>); 6] = [
    ("Video Effects", EffectKind::Video, None),
    ("Color", EffectKind::Video, Some(Category::Color)),
    ("Audio Effects", EffectKind::Audio, None),
    ("Video Transitions", EffectKind::Transition, None),
    ("Audio Transitions", EffectKind::AudioTransition, None),
    ("Generators", EffectKind::Generator, None),
];

fn in_group(d: &EffectDescriptor, kind: EffectKind, cat: Option<Category>) -> bool {
    if d.kind != kind || d.category == Category::Intrinsic {
        return false;
    }
    match (kind, cat) {
        (EffectKind::Video, Some(c)) => d.category == c,
        (EffectKind::Video, None) => d.category != Category::Color,
        _ => true,
    }
}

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

/// One row in the browser: a registry entry or a shape.
#[derive(Copy, Clone)]
struct Entry {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    kind: EffectKind,
    category: Category,
    helper: bool,
}

impl Entry {
    fn of(d: &'static EffectDescriptor) -> Entry {
        Entry { id: d.id, name: d.name, description: d.description, kind: d.kind, category: d.category, helper: d.needs_analysis }
    }
    fn get(id: &str) -> Option<Entry> {
        if let Some(d) = registry::get(id) {
            return Some(Entry::of(d));
        }
        SHAPES.iter().find(|s| s.0 == id).map(|s| Entry { id: s.0, name: s.1, description: s.2, kind: EffectKind::Generator, category: Category::Intrinsic, helper: false })
    }
}

/// Where a transition dropped near `at` goes on this track: the nearest cut (or clip head or
/// tail), its alignment, and a length that fits the clips beside it.
pub fn transition_spot(t: &Track, at: Time, want: Time) -> Option<(Time, TransitionAlign, Time)> {
    let edge = t.items.iter().flat_map(|i| [i.start, i.end()]).min_by_key(|e| ((*e - at).abs(), *e))?;
    let out = t.items.iter().find(|i| i.end() == edge);
    let inc = t.items.iter().find(|i| i.start == edge);
    let (align, limit) = match (out, inc) {
        (Some(o), Some(n)) => (TransitionAlign::Center, Time(2 * o.duration.min(n.duration).0)),
        (None, Some(n)) => (TransitionAlign::StartAtCut, n.duration),
        (Some(o), None) => (TransitionAlign::EndAtCut, o.duration),
        (None, None) => return None,
    };
    Some((edge, align, want.min(limit)))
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
    let want = Time::from_frames(rate.nominal_fps() as i64, rate).min(DEFAULT_TRANSITION.max(rate.frame_duration()));
    let res = match (d.kind, target) {
        (EffectKind::Video | EffectKind::Audio, DropTarget::Item(item)) => {
            let ok = s.track_of(item).map(|t| matches!((t.kind, d.kind), (TrackKind::Video, EffectKind::Video) | (TrackKind::Audio, EffectKind::Audio))).unwrap_or(false);
            if !ok {
                cx.commands.push(Command::Status(format!("{} goes on {} clips", d.name, if d.kind == EffectKind::Video { "video" } else { "audio" })));
                return false;
            }
            cx.edit(&format!("Add {}", d.name), |p| p.add_effect(seq, item, kind, None).map(|_| ()))
        }
        (EffectKind::Transition | EffectKind::AudioTransition, DropTarget::Track { track, at }) => {
            let Some(spot) = s.track(track).and_then(|t| transition_spot(t, at, want)) else { return false };
            cx.edit(&format!("Add {}", d.name), |p| p.add_transition(seq, track, spot.0, kind, spot.2, spot.1).map(|_| ()))
        }
        (EffectKind::Transition | EffectKind::AudioTransition, DropTarget::Item(item)) => {
            let Some(t) = s.track_of(item) else { return false };
            let Some(it) = s.item(item) else { return false };
            let near = if (playhead - it.start).abs() <= (playhead - it.end()).abs() { it.start } else { it.end() };
            let track = t.id;
            let Some(spot) = transition_spot(t, near, want) else { return false };
            cx.edit(&format!("Add {}", d.name), |p| p.add_transition(seq, track, spot.0, kind, spot.2, spot.1).map(|_| ()))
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

/// Double-click in the browser: apply to whatever is selected.
fn apply_to_selection(cx: &mut AppCtx, d: Entry) {
    if let Some(shape) = shape_for(d.id) {
        let Some(s) = cx.project.sequence(cx.seq) else { return };
        let track = s.video_tracks.first().map(|t| t.id).unwrap_or(TrackId(0));
        drop_shape(cx, shape, DropTarget::Track { track, at: cx.playhead });
        return;
    }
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
            let len = Time::from_frames(rate.nominal_fps() as i64, rate);
            // Tracks of the selected clips, else targeted tracks, else the first track.
            let mut tracks: Vec<TrackId> = cx.selection.items.iter().filter_map(|i| s.track_of(*i)).filter(|t| t.kind == want).map(|t| t.id).collect();
            if tracks.is_empty() {
                tracks = s.tracks().filter(|t| t.kind == want && t.target).map(|t| t.id).collect();
            }
            if tracks.is_empty() {
                tracks = s.tracks().filter(|t| t.kind == want).take(1).map(|t| t.id).collect();
            }
            tracks.dedup();
            let spots: Vec<(TrackId, (Time, TransitionAlign, Time))> = tracks.iter().filter_map(|id| s.track(*id).filter(|t| !t.locked).and_then(|t| transition_spot(t, playhead, len)).map(|sp| (*id, sp))).collect();
            if spots.is_empty() {
                cx.commands.push(Command::Status(format!("No cut near the playhead for {}", d.name)));
                return;
            }
            cx.edit(&format!("Add {}", d.name), |p| {
                for (t, sp) in &spots {
                    p.add_transition(seq, *t, sp.0, d.id, sp.2, sp.1)?;
                }
                Ok(())
            });
        }
        EffectKind::Generator => {
            drop_effect(cx, d.id, DropTarget::Track { track: s.video_tracks.first().map(|t| t.id).unwrap_or(TrackId(0)), at: playhead });
        }
    }
}

impl Panel for EffectsBrowser {
    fn title(&self) -> &str {
        "Effects"
    }

    fn ui(&mut self, ui: &mut Ui, cx: &mut AppCtx) {
        let mut apply: Option<Entry> = None;
        if let Some(s) = cx.panels.effects_search.take() {
            self.search = s;
        }
        style::toolbar(ui, |ui| {
            let (r, _) = ui.allocate_exact_size(vec2(16.0, ROW_H), Sense::hover());
            style::paint_icon(ui.painter(), r, Icon::Search, style::dim(ui));
            ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Search effects, transitions, generators").font(style::small()).desired_width(ui.available_width() - 4.0));
        });
        let footer_h = 46.0;
        let list_h = (ui.available_height() - footer_h).max(60.0);
        egui::ScrollArea::vertical().max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (gi, (name, kind, cat)) in GROUPS.iter().enumerate() {
                let mut entries: Vec<Entry> = registry::all().iter().filter(|d| in_group(d, *kind, *cat)).map(Entry::of).collect();
                if *kind == EffectKind::Generator {
                    entries.extend(SHAPES.iter().filter_map(|s| Entry::get(s.0)));
                }
                entries.retain(|d| self.search.is_empty() || style::contains_ci(d.name, &self.search) || style::contains_ci(d.description, &self.search) || style::contains_ci(d.id, &self.search) || (d.id.starts_with("razor.shape.") && style::contains_ci("shape", &self.search)));
                if entries.is_empty() && !self.search.is_empty() {
                    continue;
                }
                let id = Id::unique(("fx_group", gi));
                let (open, _) = style::section(ui, id, &format!("{name}  ({})", entries.len()), self.search.is_empty() || !entries.is_empty(), |_| {});
                if !open {
                    continue;
                }
                if entries.is_empty() {
                    ui.label(egui::RichText::new("    None registered yet").font(style::small()).color(style::dim(ui)));
                }
                let mut last_cat = None;
                for d in entries {
                    if *kind == EffectKind::Video && cat.is_none() && last_cat != Some(d.category) {
                        last_cat = Some(d.category);
                        ui.add_space(2.0);
                        ui.label(egui::RichText::new(format!("   {:?}", d.category)).font(egui::FontId::proportional(10.0)).color(style::dim(ui)));
                    }
                    let picked = self.picked == Some(d.id);
                    // One click-and-drag response (like the media bin): egui's dnd_drag_source
                    // lays a drag-only area over the row that ate every click and double-click.
                    let resp = {
                        {
                            let w = ui.available_width();
                            let (rect, resp) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::click_and_drag());
                            if resp.drag_started() {
                                resp.dnd_set_drag_payload(EffectDrag { kind: d.id, effect_kind: d.kind });
                            }
                            if resp.dragged() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                            }
                            let p = ui.painter();
                            if picked {
                                p.rect_filled(rect, 2.0, style::selected_fill(ui).gamma_multiply(0.5));
                            } else if resp.hovered() {
                                p.rect_filled(rect, 2.0, style::hover_fill(ui));
                            }
                            let icon = match d.kind {
                                EffectKind::Video | EffectKind::Audio => Icon::Fx,
                                EffectKind::Transition | EffectKind::AudioTransition => Icon::Transition,
                                EffectKind::Generator => Icon::Generator,
                            };
                            style::paint_icon(p, egui::Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(14.0, 14.0)), icon, style::dim(ui));
                            p.text(pos2(rect.left() + 30.0, rect.center().y), egui::Align2::LEFT_CENTER, d.name, style::body(), style::text(ui));
                            if d.helper {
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
                ui.add_space(3.0);
            }
        });
        // Footer: what the picked entry does.
        style::rule(ui);
        if let Some(d) = self.picked.and_then(Entry::get) {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(d.name).font(style::small()).strong());
                ui.label(egui::RichText::new(d.description).font(style::small()).color(style::dim(ui)));
            });
        } else {
            ui.label(egui::RichText::new("Double-click to apply to the selection, or drag onto the timeline.").font(style::small()).color(style::dim(ui)));
        }
        if let Some(d) = apply {
            apply_to_selection(cx, d);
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

    #[test]
    fn transitions_find_the_nearest_cut() {
        let t = track_with(&[(0.0, 4.0), (4.0, 0.6), (10.0, 3.0)]);
        let one = Time::from_secs(1.0);
        // Between clips 1 and 2: centered, limited by the 0.6 s clip.
        let (at, align, d) = transition_spot(&t, Time::from_secs(3.8), one).unwrap();
        assert_eq!((at, align), (Time::from_secs(4.0), TransitionAlign::Center));
        assert_eq!(d, one, "2 x 0.6 s is room for a full second");
        // Head of the clip after a gap: starts at the cut.
        let (at, align, d) = transition_spot(&t, Time::from_secs(9.0), one).unwrap();
        assert_eq!((at, align, d), (Time::from_secs(10.0), TransitionAlign::StartAtCut, one));
        // Tail of the last clip.
        let (at, align, _) = transition_spot(&t, Time::from_secs(20.0), one).unwrap();
        assert_eq!((at, align), (Time::from_secs(13.0), TransitionAlign::EndAtCut));
        // Tail of the short clip (nothing after it until 10 s): limited to its 0.6 s.
        let (at, align, d) = transition_spot(&t, Time::from_secs(4.7), Time::from_secs(3.0)).unwrap();
        assert_eq!((at, align, d), (Time::from_secs(4.6), TransitionAlign::EndAtCut, Time::from_secs(0.6)));
        assert!(transition_spot(&track_with(&[]), Time::ZERO, one).is_none());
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
        assert!(Entry::get("razor.shape.ellipse").is_some_and(|e| e.kind == EffectKind::Generator));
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
