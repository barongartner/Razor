//! Audio clips on the timeline and in the Inspector: the clip's volume drawn as a line across it
//! (with its keyframes as dots), fades drawn as ramps at the head and tail, and a fade handle in
//! each top corner. Drag a handle inward to fade in or out; drag it back to the edge to remove
//! the fade. The Inspector shows the same fades as two durations next to Volume and Pan (which
//! are the clip's intrinsic `razor.volume` and `razor.pan`, keyframable like any parameter).
//!
//! A fade is razor-core's audio transition (`razor.transition.audio_crossfade`) sitting on the
//! clip's head or tail with nothing butted against it, so it plays, exports and undoes like any
//! other transition. Only depends on razor-core, egui and `AppCtx` (the panels example builds it).

use crate::ctx::AppCtx;
use crate::theme;
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, Id, Painter, Rect, Sense, Shape, Stroke};
use razor_core::*;

pub const FADE_KIND: &str = "razor.transition.audio_crossfade";
/// Volume line range: -48 dB at the bottom of the clip, +15 dB at the top.
const DB_LO: f64 = -48.0;
const DB_HI: f64 = 15.0;
const HANDLE: f32 = 7.0;

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct FadeEdit {
    pub item: ItemId,
    /// True for the fade in (head), false for the fade out (tail).
    pub head: bool,
    pub duration: Time,
}

/// The fade transition on the item's head or tail: one that sits on that edge with no clip
/// butted against it (a transition between two clips is a crossfade, not a fade).
pub fn fade<'a>(track: &'a Track, item: &Item, head: bool) -> Option<&'a Transition> {
    let at = if head { item.start } else { item.end() };
    let butted = track.items.iter().any(|o| o.id != item.id && if head { o.end() == at } else { o.start == at });
    if butted {
        return None;
    }
    track.transitions.iter().find(|x| x.at == at && registry::get(&x.kind).map(|d| d.kind == registry::EffectKind::AudioTransition).unwrap_or(false))
}

pub fn fade_len(track: &Track, item: &Item, head: bool) -> Time {
    fade(track, item, head).map(|x| x.duration).unwrap_or(Time::ZERO)
}

/// Set a fade's length (zero removes it). Part of the caller's undo step.
pub fn set_fade(p: &mut Project, seq: SequenceId, e: FadeEdit) -> EditResult<()> {
    let s = p.seq(seq)?;
    let track = s.track_of(e.item).ok_or(EditError::NotFound(format!("{:?}", e.item)))?;
    let item = track.index_of(e.item).map(|i| &track.items[i]).ok_or(EditError::NotFound(format!("{:?}", e.item)))?;
    if track.items.iter().any(|o| o.id != e.item && if e.head { o.end() == item.start } else { o.start == item.end() }) {
        return Err(EditError::Invalid("a clip is butted against that edge: use a crossfade there".into()));
    }
    let tid = track.id;
    let at = if e.head { item.start } else { item.end() };
    let other = fade_len(track, item, !e.head);
    let d = e.duration.clamp(Time::ZERO, (item.duration - other).max(Time::ZERO));
    let existing = fade(track, item, e.head).map(|x| x.id);
    match (existing, d > Time::ZERO) {
        (Some(id), true) => p.set_transition(seq, id, Some(d), None, None),
        (Some(id), false) => p.remove_transition(seq, id),
        (None, true) => {
            let align = if e.head { TransitionAlign::StartAtCut } else { TransitionAlign::EndAtCut };
            p.add_transition(seq, tid, at, FADE_KIND, d, align).map(|_| ())
        }
        (None, false) => Ok(()),
    }
}

/// The clip's level over its own time, dB: (local time, dB) points, or one flat value.
pub fn level_points(item: &Item) -> Vec<(Time, f64)> {
    let Some(p) = item.effect("razor.volume").and_then(|e| e.param("level")) else { return vec![(Time::ZERO, 0.0)] };
    if p.animated() { p.keys.iter().map(|k| (k.t, k.v.f())).collect() } else { vec![(Time::ZERO, p.value.f())] }
}

fn db_y(content: Rect, db: f64) -> f32 {
    let f = ((db - DB_LO) / (DB_HI - DB_LO)).clamp(0.0, 1.0) as f32;
    content.bottom() - 2.0 - f * (content.height() - 4.0)
}

/// Head and tail handle rects for a clip drawn in `content` (the part under the name strip).
pub fn handle_rects(content: Rect, x_in: f32, x_out: f32) -> (Rect, Rect) {
    let y = content.top() + HANDLE / 2.0 + 1.0;
    (Rect::from_center_size(pos2(x_in.max(content.left() + HANDLE / 2.0), y), vec2(HANDLE, HANDLE)), Rect::from_center_size(pos2(x_out.min(content.right() - HANDLE / 2.0), y), vec2(HANDLE, HANDLE)))
}

/// Paint the volume line, keyframes, fade ramps and handles over an audio clip.
#[allow(clippy::too_many_arguments)]
pub fn paint(p: &Painter, track: &Track, item: &Item, content: Rect, x_of: impl Fn(Time) -> f32, selected: bool, hovered: bool) {
    if content.height() < 12.0 || content.width() < 6.0 {
        return;
    }
    let fin = fade_len(track, item, true);
    let fout = fade_len(track, item, false);
    // Fades: a dark wedge over the faded part.
    let shade = Color32::from_black_alpha(90);
    if fin > Time::ZERO {
        let x = x_of(item.start + fin);
        p.add(Shape::convex_polygon(vec![content.left_top(), pos2(x, content.top()), content.left_bottom()], shade, Stroke::NONE));
        p.line_segment([content.left_bottom(), pos2(x, content.top())], Stroke::new(1.0, Color32::from_white_alpha(140)));
    }
    if fout > Time::ZERO {
        let x = x_of(item.end() - fout);
        p.add(Shape::convex_polygon(vec![pos2(x, content.top()), content.right_top(), content.right_bottom()], shade, Stroke::NONE));
        p.line_segment([pos2(x, content.top()), content.right_bottom()], Stroke::new(1.0, Color32::from_white_alpha(140)));
    }
    // Volume line.
    let pts = level_points(item);
    let col = Color32::from_rgb(0xF2, 0xD0, 0x6B);
    let mut line = vec![pos2(content.left(), db_y(content, pts[0].1))];
    for (t, db) in &pts {
        line.push(pos2(x_of(item.start + *t).clamp(content.left(), content.right()), db_y(content, *db)));
    }
    line.push(pos2(content.right(), db_y(content, pts[pts.len() - 1].1)));
    p.add(Shape::line(line, Stroke::new(1.2, col)));
    if pts.len() > 1 {
        for (t, db) in &pts {
            let x = x_of(item.start + *t);
            if x >= content.left() - 1.0 && x <= content.right() + 1.0 {
                p.circle_filled(pos2(x, db_y(content, *db)), 2.5, col);
            }
        }
    }
    // Handles: always on the selected clip, on hover otherwise, and wherever a fade exists.
    let (a, b) = handle_rects(content, x_of(item.start + fin), x_of(item.end() - fout));
    for (r, on) in [(a, fin > Time::ZERO), (b, fout > Time::ZERO)] {
        if selected || hovered || on {
            p.rect_filled(r, CornerRadius::same(1), if on { Color32::WHITE } else { Color32::from_white_alpha(200) });
            p.rect_stroke(r, CornerRadius::same(1), Stroke::new(1.0, Color32::from_black_alpha(160)), egui::StrokeKind::Outside);
        }
    }
}

/// Drag state kept in egui memory between frames.
#[derive(Clone, Copy)]
struct Dragging {
    item: ItemId,
    head: bool,
}

/// Fade handle widgets for the audio clips on screen. Call right after the timeline's own
/// track-area `interact` (handles sit on top of it, so pressing one doesn't start a clip drag).
/// `clips` is (track, item, content rect) for every visible audio clip; `time_at` maps a screen
/// x back to sequence time. Returns true while a handle is hovered or dragged.
pub fn handles(ui: &mut egui::Ui, cx: &mut AppCtx, clips: &[(TrackId, ItemId, Rect)], x_of: impl Fn(Time) -> f32, time_at: impl Fn(f32) -> Time) -> bool {
    let mem = Id::unique("razor-fade-drag");
    let mut busy = false;
    let seq = cx.seq;
    for (tid, iid, content) in clips {
        let s = cx.sequence();
        let (Some(track), Some(item)) = (s.track(*tid), s.item(*iid)) else { continue };
        if track.locked || content.height() < 12.0 || content.width() < 3.0 * HANDLE {
            continue;
        }
        let fin = fade_len(track, item, true);
        let fout = fade_len(track, item, false);
        let (a, b) = handle_rects(*content, x_of(item.start + fin), x_of(item.end() - fout));
        let (start, end, dur) = (item.start, item.end(), item.duration);
        for (head, r) in [(true, a), (false, b)] {
            let resp = ui.interact(r.expand(2.0), Id::unique(("razor-fade", iid.0, head)), Sense::drag()).on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
            if resp.hovered() {
                busy = true;
                resp.clone().on_hover_text(if head { "Drag to fade in" } else { "Drag to fade out" });
            }
            if resp.drag_started() {
                cx.history.begin(if head { "Fade In" } else { "Fade Out" }, &cx.project);
                ui.data_mut(|d| d.insert_temp(mem, Dragging { item: *iid, head }));
            }
            let mine = ui.data(|d| d.get_temp::<Dragging>(mem)).map(|g| g.item == *iid && g.head == head).unwrap_or(false);
            if mine && resp.dragged() {
                busy = true;
                if let Some(pos) = resp.interact_pointer_pos() {
                    let t = time_at(pos.x);
                    let d = if head { t - start } else { end - t };
                    let d = d.clamp(Time::ZERO, dur).round_frame(cx.rate());
                    let e = FadeEdit { item: *iid, head, duration: d };
                    let _ = cx.history.apply("fade", &mut cx.project, |p| set_fade(p, seq, e));
                }
            }
            if mine && resp.drag_stopped() {
                cx.history.commit(&mut cx.project);
                ui.data_mut(|d| d.remove::<Dragging>(mem));
            }
        }
    }
    busy
}

/// The Inspector's fade rows for an audio clip. Returns an edit to apply.
pub fn inspector_ui(ui: &mut egui::Ui, track: &Track, item: &Item, rate: Rate) -> Option<FadeEdit> {
    if track.kind != TrackKind::Audio {
        return None;
    }
    let mut out = None;
    ui.add_space(2.0);
    ui.label(egui::RichText::new("Fades").font(theme::medium(11.5)).color(theme::TEXT_DIM));
    egui::Grid::new(("razor-fades", item.id.0)).num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
        for (head, label) in [(true, "Fade In"), (false, "Fade Out")] {
            ui.label(egui::RichText::new(label).font(theme::body(11.5)));
            let butted = track.items.iter().any(|o| o.id != item.id && if head { o.end() == item.start } else { o.start == item.end() });
            if butted {
                ui.label(egui::RichText::new("crossfade edge").font(theme::body(11.0)).color(theme::TEXT_FAINT));
            } else {
                // While the value is dragged it lives in egui memory; the fade changes once, on
                // release (one undo step), or right away when typed.
                let cur = fade_len(track, item, head).secs();
                let key = Id::unique(("razor-fade-value", item.id.0, head));
                let mut v = ui.data(|d| d.get_temp::<f64>(key)).unwrap_or(cur);
                let r = ui.add(egui::DragValue::new(&mut v).range(0.0..=item.duration.secs()).speed(0.01).suffix(" s").max_decimals(2));
                if r.dragged() {
                    ui.data_mut(|d| d.insert_temp(key, v));
                } else {
                    ui.data_mut(|d| d.remove::<f64>(key));
                    if (r.changed() || r.drag_stopped()) && (v - cur).abs() > 1e-6 {
                        out = Some(FadeEdit { item: item.id, head, duration: Time::from_secs(v).round_frame(rate) });
                    }
                }
            }
            ui.end_row();
        }
    });
    ui.add_space(2.0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audio_project() -> (Project, SequenceId, TrackId, ItemId) {
        let mut p = Project::new("P");
        let seq = p.active_sequence.unwrap();
        let info = MediaInfo::audio_file(Time::from_secs(10.0), 48000, 2, "pcm_s16le", "wav", 1);
        let m = p.import_media("/x/talk.wav", info, None).unwrap();
        let t = p.sequence(seq).unwrap().audio_tracks[0].id;
        let items = p.add_clip(seq, m, None, Time::from_secs(1.0), None, Some(t), ops::PlaceMode::Overwrite).unwrap();
        (p, seq, t, items[0])
    }

    #[test]
    fn fade_in_and_out_add_change_and_remove() {
        let (mut p, seq, t, it) = audio_project();
        set_fade(&mut p, seq, FadeEdit { item: it, head: true, duration: Time::from_secs(1.0) }).unwrap();
        set_fade(&mut p, seq, FadeEdit { item: it, head: false, duration: Time::from_secs(2.0) }).unwrap();
        let tr = p.sequence(seq).unwrap().track(t).unwrap().clone();
        let item = &tr.items[tr.index_of(it).unwrap()];
        assert_eq!(fade_len(&tr, item, true), Time::from_secs(1.0));
        assert_eq!(fade_len(&tr, item, false), Time::from_secs(2.0));
        // The fade in sits inside the clip, starting at its head.
        let x = fade(&tr, item, true).unwrap();
        assert_eq!(tr.transition_range(x).start, item.start);
        set_fade(&mut p, seq, FadeEdit { item: it, head: true, duration: Time::from_secs(0.5) }).unwrap();
        set_fade(&mut p, seq, FadeEdit { item: it, head: false, duration: Time::ZERO }).unwrap();
        let tr = p.sequence(seq).unwrap().track(t).unwrap();
        let item = &tr.items[tr.index_of(it).unwrap()];
        assert_eq!(fade_len(tr, item, true), Time::from_secs(0.5));
        assert_eq!(fade_len(tr, item, false), Time::ZERO);
        assert_eq!(tr.transitions.len(), 1);
        // The graph plays it as a fade from silence.
        let g = resolve_audio(&p, seq, TimeRange::new(Time::ZERO, Time::from_secs(20.0))).unwrap();
        assert_eq!(g.fades.len(), 1);
        assert_eq!(g.fades[0].from, None);
        assert_eq!(g.fades[0].to, Some(it));
    }

    #[test]
    fn fades_never_overlap() {
        let (mut p, seq, t, it) = audio_project();
        set_fade(&mut p, seq, FadeEdit { item: it, head: true, duration: Time::from_secs(7.0) }).unwrap();
        set_fade(&mut p, seq, FadeEdit { item: it, head: false, duration: Time::from_secs(7.0) }).unwrap();
        let tr = p.sequence(seq).unwrap().track(t).unwrap();
        let item = &tr.items[tr.index_of(it).unwrap()];
        assert!(fade_len(tr, item, true) + fade_len(tr, item, false) <= item.duration);
    }

    #[test]
    fn volume_line_follows_keys() {
        let (mut p, seq, _, it) = audio_project();
        p.apply_volume_keys(seq, it, &[(Time::ZERO, 0.0), (Time::from_secs(2.0), -12.0)], None).unwrap();
        let item = p.sequence(seq).unwrap().item(it).unwrap();
        assert_eq!(level_points(item), vec![(Time::ZERO, 0.0), (Time::from_secs(2.0), -12.0)]);
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 50.0));
        assert!(db_y(r, -12.0) > db_y(r, 0.0));
    }
}
