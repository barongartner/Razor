//! Painting the timeline. Only on-screen clips are visited; clips under three pixels wide merge
//! into one run per track, so a zoomed-out 30-minute edit costs about as much as a short one.

use super::*;
use eframe::egui::{Align2, Color32, CornerRadius, Mesh, Painter, Shape, Stroke, StrokeKind};
use razor_core::registry;

const STRIP_H: f32 = 16.0;
const INTRINSIC: [&str; 4] = ["razor.transform", "razor.opacity", "razor.volume", "razor.pan"];

fn row_rect(reg: &Regions, row: &layout::Row, scroll_y: f32) -> Rect {
    Rect::from_min_size(pos2(reg.tracks.left(), reg.tracks.top() + row.y - scroll_y), vec2(reg.tracks.width(), row.h))
}

fn track_label(kind: TrackKind, index: usize) -> String {
    format!("{}{}", if kind == TrackKind::Video { "V" } else { "A" }, index + 1)
}

impl TimelineView {
    pub(super) fn paint(&mut self, ui: &egui::Ui, cx: &AppCtx, reg: &Regions, map: TimeMap, rate: Rate, vis: &mut dyn ClipVisuals) {
        let painter = ui.painter().clone();
        // The panel background is painted in `ui` before the widgets, under the timecode field.
        painter.rect_filled(reg.tracks, CornerRadius::ZERO, theme::BG0);
        let tp = painter.with_clip_rect(reg.tracks);
        self.paint_rows_bg(&tp, cx, reg);
        self.paint_inout_tracks(&tp, cx, reg, map);
        self.paint_items(&tp, cx, reg, map, vis);
        self.paint_drag_overlays(&tp, cx, reg, map, rate);
        if cx.sequence().items().next().is_none() && self.drag.is_none() {
            tp.text(reg.tracks.center(), Align2::CENTER_CENTER, "Drop footage here, or Ctrl+I to import", theme::body(13.0), theme::TEXT_FAINT);
        }
        self.paint_file_drop(ui, &tp, cx, reg, map, rate);

        // Playhead and snap line through the tracks.
        let px = map.x(cx.playhead);
        if px >= reg.tracks.left() - 1.0 && px <= reg.tracks.right() + 1.0 {
            tp.vline(px.round() + 0.5, reg.tracks.y_range(), Stroke::new(1.0, theme::ACCENT));
        }
        if let Some(s) = self.snap_at {
            let x = map.x(s).round() + 0.5;
            let full = Rect::from_min_max(pos2(reg.ruler.left(), reg.ruler.top()), reg.tracks.max);
            let sp = painter.with_clip_rect(full);
            sp.vline(x, full.y_range(), Stroke::new(1.0, theme::SNAP));
            let y = reg.tracks.top();
            sp.add(Shape::convex_polygon(vec![pos2(x - 5.0, y), pos2(x + 5.0, y), pos2(x, y + 6.0)], theme::SNAP, Stroke::NONE));
            let y = reg.tracks.bottom();
            sp.add(Shape::convex_polygon(vec![pos2(x - 5.0, y), pos2(x, y - 6.0), pos2(x + 5.0, y)], theme::SNAP, Stroke::NONE));
        }

        let c = self.chrome;
        if c.headers {
            self.paint_headers(&painter.with_clip_rect(reg.headers), cx, reg);
        }
        self.paint_ruler(&painter.with_clip_rect(reg.ruler), cx, reg, map, rate);
        if c.headers {
            self.paint_corner(ui, &painter, reg);
        }
        if c.tools {
            self.paint_tools(ui, &painter, reg);
        }
        if c.nav {
            self.paint_nav(&painter, cx, reg);
            self.paint_zoom(&painter, reg);
        }
        if c.vscroll {
            self.paint_vscroll(&painter, reg);
        }
        // Panel edges.
        painter.hline(reg.all.x_range(), reg.ruler.bottom() - 0.5, Stroke::new(1.0, theme::LINE));
        if c.headers {
            painter.vline(reg.headers.right() - 0.5, reg.all.y_range(), Stroke::new(1.0, theme::LINE));
        }
        if c.tools {
            painter.vline(reg.tools.right() - 0.5, reg.all.y_range(), Stroke::new(1.0, theme::LINE));
        }
        if c.nav {
            painter.hline(reg.all.x_range(), reg.nav.top() + 0.5, Stroke::new(1.0, theme::LINE));
        }
    }

    fn paint_rows_bg(&self, p: &Painter, cx: &AppCtx, reg: &Regions) {
        let s = cx.sequence();
        for row in &self.rows.rows {
            let r = row_rect(reg, row, self.scroll_y);
            if r.bottom() < reg.tracks.top() || r.top() > reg.tracks.bottom() {
                continue;
            }
            let targeted = s.track(row.track).map(|t| t.target).unwrap_or(false);
            let fill = if targeted { theme::LANE_TARGET } else { theme::LANE };
            p.rect_filled(r.shrink2(vec2(0.0, 0.5)), CornerRadius::ZERO, fill);
            p.hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, theme::LINE_SOFT));
            if s.track(row.track).map(|t| t.locked).unwrap_or(false) {
                // Hatch locked tracks.
                let st = Stroke::new(1.0, Color32::from_white_alpha(10));
                let mut x = r.left() - r.height();
                while x < r.right() {
                    p.line_segment([pos2(x, r.bottom()), pos2(x + r.height(), r.top())], st);
                    x += 9.0;
                }
            }
        }
        let dy = reg.tracks.top() + self.rows.divider - self.scroll_y;
        let d = Rect::from_min_size(pos2(reg.tracks.left(), dy), vec2(reg.tracks.width(), layout::DIVIDER));
        p.rect_filled(d, CornerRadius::ZERO, theme::BG2);
        p.hline(d.x_range(), d.center().y, Stroke::new(1.0, theme::LINE));
    }

    fn paint_inout_tracks(&self, p: &Painter, cx: &AppCtx, reg: &Regions, map: TimeMap) {
        let s = cx.sequence();
        if s.mark_in.is_none() && s.mark_out.is_none() {
            return;
        }
        let a = s.mark_in.map(|t| map.x(t)).unwrap_or(reg.tracks.left() - 10.0).max(reg.tracks.left() - 10.0);
        let b = s.mark_out.map(|t| map.x(t)).unwrap_or(reg.tracks.right() + 10.0).min(reg.tracks.right() + 10.0);
        if b > a {
            p.rect_filled(Rect::from_min_max(pos2(a, reg.tracks.top()), pos2(b, reg.tracks.bottom())), CornerRadius::ZERO, Color32::from_white_alpha(7));
        }
        let st = Stroke::new(1.0, theme::alpha(theme::ACCENT, 0.35));
        if let Some(t) = s.mark_in {
            p.vline(map.x(t).round() + 0.5, reg.tracks.y_range(), st);
        }
        if let Some(t) = s.mark_out {
            p.vline(map.x(t).round() - 0.5, reg.tracks.y_range(), st);
        }
    }

    fn paint_items(&mut self, p: &Painter, cx: &AppCtx, reg: &Regions, map: TimeMap, vis: &mut dyn ClipVisuals) {
        let s = cx.sequence();
        let t0 = map.time(reg.tracks.left() - 2.0);
        let t1 = map.time(reg.tracks.right() + 2.0);
        for ri in 0..self.rows.rows.len() {
            let row = self.rows.rows[ri];
            let rr = row_rect(reg, &row, self.scroll_y);
            if rr.bottom() < reg.tracks.top() || rr.top() > reg.tracks.bottom() {
                continue;
            }
            let Some(track) = s.track(row.track) else { continue };
            let body = Rect::from_min_max(pos2(rr.left(), rr.top() + 1.0), pos2(rr.right(), rr.bottom() - 2.0));
            let first = track.items.partition_point(|it| it.end() <= t0);
            let mut run: Option<(f32, f32, Color32)> = None;
            let flush = |run: &mut Option<(f32, f32, Color32)>| {
                if let Some((a, b, c)) = run.take() {
                    p.rect_filled(Rect::from_min_max(pos2(a, body.top()), pos2(b.max(a + 1.0), body.bottom())), CornerRadius::ZERO, c);
                }
            };
            for it in &track.items[first..] {
                if it.start > t1 {
                    break;
                }
                let x0 = map.x(it.start);
                let x1 = map.x(it.end());
                if x1 - x0 < 3.0 {
                    let c = theme::clip_color(&it.kind, it.label);
                    match &mut run {
                        Some((_, b, _)) if x0 - *b <= 1.0 => *b = x1.max(*b),
                        _ => {
                            flush(&mut run);
                            run = Some((x0, x1, c));
                        }
                    }
                    continue;
                }
                flush(&mut run);
                let r = Rect::from_min_max(pos2(x0, body.top()), pos2(x1, body.bottom()));
                self.paint_item(p, cx, reg, map, it, r, track.kind, vis);
            }
            flush(&mut run);
            for x in &track.transitions {
                // Cheap reject on the cut first; transition_range walks the track's items.
                if x.at + x.duration < t0 || x.at - x.duration > t1 {
                    continue;
                }
                let tr = track.transition_range(x);
                if tr.end < t0 || tr.start > t1 {
                    continue;
                }
                let r = Rect::from_min_max(pos2(map.x(tr.start), body.top()), pos2(map.x(tr.end), body.top() + (body.height() * 0.5).max(12.0)));
                let selected = cx.selection.transition == Some(x.id);
                p.rect_filled(r, CornerRadius::same(3), theme::alpha(theme::BG_ACTIVE, 0.94));
                p.line_segment([pos2(r.left() + 1.0, r.bottom() - 1.0), pos2(r.right() - 1.0, r.top() + 1.0)], Stroke::new(1.0, theme::TEXT_FAINT));
                p.rect_stroke(r, CornerRadius::same(3), Stroke::new(if selected { 2.0 } else { 1.0 }, if selected { theme::ACCENT } else { theme::LINE_STRONG }), StrokeKind::Inside);
                if r.width() > 70.0 {
                    let name = registry::get(&x.kind).map(|d| d.name).unwrap_or("Transition");
                    p.with_clip_rect(r.intersect(reg.tracks)).text(pos2(r.left() + 5.0, r.center().y), Align2::LEFT_CENTER, name, theme::medium(10.0), theme::TEXT);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_item(&mut self, p: &Painter, cx: &AppCtx, reg: &Regions, map: TimeMap, it: &Item, r: Rect, kind: TrackKind, vis: &mut dyn ClipVisuals) {
        let selected = self.sel.contains(&it.id);
        let highlighted = self.hl.contains(&it.id);
        let offline = it.media().and_then(|m| cx.project.media(m)).map(|m| m.offline).unwrap_or(false);
        let mut base = if offline { theme::OFFLINE_CLIP } else { theme::clip_color(&it.kind, it.label) };
        let mut strip_c = theme::strip_color(base);
        if selected {
            // Design.md: the selected body mixes 10% toward white.
            base = theme::lighten(base, 0.10);
            strip_c = theme::lighten(strip_c, 0.10);
        }
        if !it.enabled {
            base = theme::alpha(base, 0.35);
            strip_c = theme::alpha(strip_c, 0.35);
        }
        let radius = CornerRadius::same(3);
        p.rect_filled(r, radius, base);
        if matches!(it.kind, ItemKind::Adjustment) {
            // 45 degree hatch, white at 6%, 6 px apart.
            let hp = p.with_clip_rect(r.intersect(reg.tracks));
            let st = Stroke::new(1.0, Color32::from_white_alpha(15));
            let mut x = r.left().max(reg.tracks.left() - r.height()) - r.height();
            let end = r.right().min(reg.tracks.right() + r.height());
            while x < end {
                hp.line_segment([pos2(x, r.bottom()), pos2(x + r.height(), r.top())], st);
                x += 6.0;
            }
        }
        let vis_rect = r.intersect(reg.tracks);
        let tall = r.height() >= 26.0;
        let content = if tall { Rect::from_min_max(pos2(r.left(), r.top() + STRIP_H), r.max) } else { r };

        // Inside the clip: thumbnails, waveform or title text.
        if content.height() >= 10.0 && vis_rect.width() > 4.0 {
            let cp = p.with_clip_rect(content.intersect(reg.tracks).shrink(1.0));
            match &it.kind {
                ItemKind::Media { media, stream: Stream::Video, .. } if !offline => {
                    self.paint_thumbs(&cp, map, it, *media, content, reg, vis);
                }
                ItemKind::Media { media, stream: Stream::Audio { index }, .. } if !offline => {
                    self.paint_wave(&cp, map, it, *media, *index, content, reg, base, vis);
                }
                // Short lanes show the name instead (the two would overlap).
                ItemKind::Title(t) if tall && content.height() >= 14.0 => {
                    let x = r.left().max(reg.tracks.left()) + 6.0;
                    cp.text(pos2(x, content.center().y), Align2::LEFT_CENTER, t.text.lines().next().unwrap_or(""), theme::semibold(11.5), theme::alpha(theme::TEXT, 0.75));
                }
                _ => {}
            }
        }
        // Audio clips: volume line, keyframes, fade ramps and handles (gaps/audio_clip.rs).
        if kind == TrackKind::Audio && tall && !offline {
            if let Some(track) = cx.sequence().track_of(it.id) {
                let hovered = matches!(self.hover, Some((Hit::Item { item, .. }, _)) if item == it.id);
                crate::gaps::audio_clip::paint(&p.with_clip_rect(content.intersect(reg.tracks)), track, it, content, |t| map.x(t), selected, hovered);
            }
        }
        if offline {
            p.with_clip_rect(vis_rect).text(pos2(r.left().max(reg.tracks.left()) + 6.0, content.center().y), Align2::LEFT_CENTER, "Media offline", theme::medium(10.0), theme::TEXT_ON_CLIP);
        }

        if tall {
            let strip = Rect::from_min_max(r.min, pos2(r.right(), r.top() + STRIP_H));
            p.rect_filled(strip, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, strip_c);
            let sp = p.with_clip_rect(strip.intersect(reg.tracks).shrink2(vec2(1.0, 0.0)));
            let mut right = r.right().min(reg.tracks.right()) - 4.0;
            // Badges: speed, then fx.
            if let Some(spd) = it.speed() {
                if !spd.is_normal() && r.width() > 60.0 {
                    let txt = if !spd.remap.is_empty() {
                        "ramp".to_string()
                    } else {
                        format!("{}{:.0}%", if spd.reverse { "-" } else { "" }, spd.rate * 100.0)
                    };
                    let g = sp.layout_no_wrap(txt, theme::medium(10.0), theme::TEXT_ON_CLIP);
                    let br = Rect::from_min_size(pos2(right - g.size().x - 6.0, strip.top() + 2.0), vec2(g.size().x + 6.0, STRIP_H - 4.0));
                    sp.rect_filled(br, CornerRadius::same(2), Color32::from_black_alpha(90));
                    sp.galley(pos2(br.left() + 3.0, br.center().y - g.size().y / 2.0), g, theme::TEXT_ON_CLIP);
                    right = br.left() - 3.0;
                }
            }
            let fx = it.effects.iter().any(|e| !INTRINSIC.contains(&e.kind.as_str()));
            if fx && r.width() > 40.0 {
                let br = Rect::from_min_size(pos2(right - 15.0, strip.top() + 2.0), vec2(15.0, STRIP_H - 4.0));
                sp.rect_filled(br, CornerRadius::same(2), theme::ACCENT);
                sp.text(br.center(), Align2::CENTER_CENTER, "fx", theme::semibold(10.0), theme::TEXT_ON_ACCENT);
                right = br.left() - 3.0;
            }
            if r.width() > 18.0 {
                let x = r.left().max(reg.tracks.left()) + 5.0;
                let np = sp.with_clip_rect(Rect::from_min_max(pos2(x - 2.0, strip.top()), pos2(right, strip.bottom())).intersect(strip));
                let color = if it.enabled { theme::TEXT_ON_CLIP } else { theme::TEXT_FAINT };
                np.text(pos2(x, strip.center().y), Align2::LEFT_CENTER, &it.name, theme::body(11.0), color);
            }
        } else if r.width() > 24.0 && r.height() >= 13.0 {
            let x = r.left().max(reg.tracks.left()) + 4.0;
            p.with_clip_rect(vis_rect.shrink2(vec2(2.0, 0.0))).text(pos2(x, r.center().y), Align2::LEFT_CENTER, &it.name, theme::body(11.0), theme::TEXT_ON_CLIP);
        }

        // Clip markers along the top edge.
        for m in &it.markers {
            let x = map.x(it.start + m.time);
            if x < r.left() || x > r.right() {
                continue;
            }
            let c = theme::marker_color(m.color);
            p.add(Shape::convex_polygon(vec![pos2(x - 3.5, r.top()), pos2(x + 3.5, r.top()), pos2(x, r.top() + 5.0)], c, Stroke::NONE));
        }

        if selected {
            // 2 px accent inside the clip, then a 1 px dark line so it reads on yellow clips.
            p.rect_stroke(r, radius, Stroke::new(2.0, theme::ACCENT), StrokeKind::Inside);
            p.rect_stroke(r.shrink(2.0), CornerRadius::same(2), Stroke::new(1.0, theme::BG0), StrokeKind::Inside);
        } else {
            p.rect_stroke(r, radius, Stroke::new(1.0, theme::darken(base, 0.45)), StrokeKind::Inside);
        }
        if highlighted {
            // Clips Claude touched: periwinkle outline and a soft outer glow.
            p.rect_stroke(r.expand(1.0), CornerRadius::same(4), Stroke::new(3.0, theme::alpha(theme::AI, 0.35)), StrokeKind::Outside);
            p.rect_stroke(r, radius, Stroke::new(1.0, theme::AI), StrokeKind::Inside);
        }
        let _ = kind;
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_thumbs(&mut self, p: &Painter, map: TimeMap, it: &Item, media: MediaId, content: Rect, reg: &Regions, vis: &mut dyn ClipVisuals) {
        let h = content.height() - 2.0;
        if h < 14.0 {
            return;
        }
        let Some(first) = vis.thumbnail(media, it.source_time(Time::ZERO).unwrap_or(Time::ZERO)) else { return };
        let aspect = if first.size.y > 0.0 { first.size.x / first.size.y } else { 16.0 / 9.0 };
        let w = (h * aspect).max(8.0);
        let a = content.left().max(reg.tracks.left() - w);
        let start_i = ((a - content.left()) / w).floor().max(0.0) as i32;
        let end_x = content.right().min(reg.tracks.right());
        let mut i = start_i;
        let mut n = 0;
        while n < 64 {
            let x = content.left() + i as f32 * w;
            if x > end_x {
                break;
            }
            let local = map.time(x + w / 2.0) - it.start;
            let src = it.source_time(local.clamp(Time::ZERO, it.duration)).unwrap_or(Time::ZERO);
            if let Some(th) = vis.thumbnail(media, src) {
                let r = Rect::from_min_size(pos2(x, content.top() + 1.0), vec2(w, h));
                p.image(th.texture, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::from_white_alpha(220));
            }
            i += 1;
            n += 1;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_wave(&mut self, p: &Painter, map: TimeMap, it: &Item, media: MediaId, stream: u32, content: Rect, reg: &Regions, _base: Color32, vis: &mut dyn ClipVisuals) {
        let a = content.left().max(reg.tracks.left());
        let b = content.right().min(reg.tracks.right());
        let cols = ((b - a).floor() as usize).clamp(1, 4096);
        if b - a < 2.0 {
            return;
        }
        let la = (map.time(a) - it.start).clamp(Time::ZERO, it.duration);
        let lb = (map.time(b) - it.start).clamp(Time::ZERO, it.duration);
        let (Some(sa), Some(sb)) = (it.source_time(la), it.source_time(lb)) else { return };
        let range = TimeRange::new(sa.min(sb), sa.max(sb));
        if !vis.peaks(media, stream, range, cols, &mut self.peaks) {
            return;
        }
        let mid = content.center().y;
        let amp = content.height() * 0.46;
        let color = theme::WAVEFORM;
        let mut mesh = Mesh::default();
        let step = (b - a) / cols as f32;
        for (i, (lo, hi)) in self.peaks.iter().take(cols).enumerate() {
            let x = a + i as f32 * step;
            let r = Rect::from_min_max(pos2(x, mid - hi.clamp(-1.0, 1.0) * amp - 0.5), pos2(x + step.max(1.0), mid - lo.clamp(-1.0, 1.0) * amp + 0.5));
            mesh.add_colored_rect(r, color);
        }
        p.add(Shape::mesh(mesh));
    }

    fn paint_drag_overlays(&self, p: &Painter, cx: &AppCtx, reg: &Regions, map: TimeMap, rate: Rate) {
        let mods = p.ctx().input(|i| i.modifiers);
        let ptr = p.ctx().input(|i| i.pointer.latest_pos());
        match &self.drag {
            Some(Drag::Move { items, delta, dtrack, .. }) => {
                let insert = mods.ctrl || mods.command;
                // Swap moves: the clip it would trade places with lights up instead of a ghost.
                let swap = if self.chrome.swap_moves && *dtrack == 0 && !mods.alt { self.swap_pair(cx, reg, items) } else { None };
                if let Some((_, target)) = swap {
                    let s = cx.sequence();
                    let partners = cx.project.expand_linked(cx.seq, &[target]);
                    for id in partners {
                        let (Some(it), Some(tr)) = (s.item(id), s.track_of(id)) else { continue };
                        let Some(row) = self.rows.of_track(tr.id) else { continue };
                        let rr = row_rect(reg, row, self.scroll_y);
                        let r = Rect::from_min_max(pos2(map.x(it.start), rr.top() + 1.0), pos2(map.x(it.end()), rr.bottom() - 2.0));
                        p.rect_filled(r, CornerRadius::same(3), theme::alpha(theme::ACCENT, 0.18));
                        p.rect_stroke(r, CornerRadius::same(3), Stroke::new(2.0, theme::ACCENT), StrokeKind::Inside);
                    }
                    if let Some(pt) = ptr {
                        let name = s.item(target).map(|i| i.name.as_str()).unwrap_or("clip");
                        drag_label(p, pt, &format!("Swap with {name}"));
                    }
                    return;
                }
                for m in items {
                    let idx = m.index as i32 + dtrack;
                    let Some(row) = self.rows.of_index(m.kind, idx.max(0) as usize) else { continue };
                    let rr = row_rect(reg, row, self.scroll_y);
                    let x0 = map.x(m.start + *delta);
                    let x1 = map.x(m.start + *delta + m.duration);
                    let r = Rect::from_min_max(pos2(x0, rr.top() + 1.0), pos2(x1.max(x0 + 2.0), rr.bottom() - 2.0));
                    p.rect_filled(r, CornerRadius::same(2), theme::alpha(m.color, 0.6));
                    p.rect_stroke(r, CornerRadius::same(2), Stroke::new(1.0, Color32::from_white_alpha(200)), StrokeKind::Inside);
                    if insert {
                        p.vline(x0, rr.y_range(), Stroke::new(2.0, theme::ACCENT));
                    }
                }
                if let Some(pt) = ptr {
                    let mut txt = geom::signed_timecode(*delta, rate);
                    if *dtrack != 0 {
                        txt.push_str(&format!("   {:+} track{}", dtrack, if dtrack.abs() == 1 { "" } else { "s" }));
                    }
                    if mods.alt {
                        txt.push_str("   copy");
                    }
                    if insert {
                        txt.push_str("   insert");
                    }
                    drag_label(p, pt, &txt);
                }
            }
            Some(Drag::Live { kind, applied, .. }) => {
                if let Some(pt) = ptr {
                    let what = match kind {
                        Live::Trim { mode: TrimMode::Normal, .. } => "Trim",
                        Live::Trim { mode: TrimMode::Ripple, .. } => "Ripple",
                        Live::Trim { mode: TrimMode::Roll, .. } => "Roll",
                        Live::Stretch { .. } => "Stretch",
                        Live::Slip => "Slip",
                        Live::Slide => "Slide",
                    };
                    drag_label(p, pt, &format!("{what}  {}", geom::signed_timecode(*applied, rate)));
                }
            }
            Some(Drag::Marquee { start, .. }) | Some(Drag::ZoomBox { start }) => {
                if let Some(pt) = ptr {
                    let r = Rect::from_two_pos(*start, pt);
                    p.rect_filled(r, CornerRadius::ZERO, theme::alpha(theme::ACCENT, 0.07));
                    p.rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.0, theme::alpha(theme::ACCENT, 0.7)), StrokeKind::Inside);
                }
            }
            None => {
                // Razor preview line.
                if let (Tool::Razor, Some((h, pt))) = (self.tool, self.hover) {
                    let mut t = map.time(pt.x).round_frame(rate);
                    if self.snapping {
                        if let Some(s) = self.razor_snap(cx, t, &map) {
                            t = s;
                        }
                    }
                    let x = map.x(t).round() + 0.5;
                    if mods.shift {
                        p.vline(x, reg.tracks.y_range(), Stroke::new(1.0, theme::DANGER));
                    } else if let Hit::Item { track, .. } = h {
                        if let Some(row) = self.rows.of_track(track) {
                            let rr = row_rect(reg, row, self.scroll_y);
                            p.vline(x, rr.y_range(), Stroke::new(1.5, theme::DANGER));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn paint_file_drop(&self, ui: &egui::Ui, p: &Painter, cx: &AppCtx, reg: &Regions, map: TimeMap, rate: Rate) {
        let hovering = ui.input(|i| !i.raw.hovered_files.is_empty());
        if !hovering {
            return;
        }
        let Some(pt) = ui.input(|i| i.pointer.hover_pos()) else { return };
        if !reg.tracks.contains(pt) {
            return;
        }
        let t = map.time(pt.x).max(Time::ZERO).round_frame(rate);
        let x = map.x(t);
        p.vline(x, reg.tracks.y_range(), Stroke::new(2.0, theme::ACCENT));
        drag_label(p, pt, &format!("Place at {}", t.timecode(rate)));
        let _ = cx;
    }

    fn paint_headers(&self, p: &Painter, cx: &AppCtx, reg: &Regions) {
        let s = cx.sequence();
        p.rect_filled(reg.headers, CornerRadius::ZERO, theme::BG1);
        for row in &self.rows.rows {
            let top = reg.headers.top() + row.y - self.scroll_y;
            let rect = Rect::from_min_size(pos2(reg.headers.left(), top), vec2(HEADER_W, row.h));
            if rect.bottom() < reg.headers.top() || rect.top() > reg.headers.bottom() {
                continue;
            }
            let Some(track) = s.track(row.track) else { continue };
            p.rect_filled(rect.shrink2(vec2(0.0, 0.5)), CornerRadius::ZERO, theme::BG2);
            p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, theme::BG0));
            let label = track_label(row.kind, row.index);
            for b in header_buttons(track, rect) {
                let hovered = p.ctx().input(|i| i.pointer.hover_pos()).map(|q| b.rect.contains(q)).unwrap_or(false);
                match b.kind {
                    HeaderButtonKind::Target => {
                        let (fill, txt) = if b.on { (theme::ACCENT, theme::TEXT_ON_ACCENT) } else { (if hovered { theme::BG4 } else { theme::BG3 }, theme::TEXT_DIM) };
                        p.rect_filled(b.rect, CornerRadius::same(3), fill);
                        p.text(b.rect.center(), Align2::CENTER_CENTER, &label, theme::semibold(10.5), txt);
                    }
                    HeaderButtonKind::Mute | HeaderButtonKind::Solo => {
                        let on_fill = if b.kind == HeaderButtonKind::Mute { theme::MUTE_ON } else { theme::ACCENT };
                        let (fill, txt) = if b.on { (on_fill, theme::TEXT_ON_ACCENT) } else { (if hovered { theme::BG4 } else { theme::BG3 }, theme::TEXT_DIM) };
                        p.rect_filled(b.rect, CornerRadius::same(3), fill);
                        p.text(b.rect.center(), Align2::CENTER_CENTER, if b.kind == HeaderButtonKind::Mute { "M" } else { "S" }, theme::semibold(10.0), txt);
                    }
                    HeaderButtonKind::Eye | HeaderButtonKind::Lock | HeaderButtonKind::Sync => {
                        if hovered {
                            p.rect_filled(b.rect, CornerRadius::same(3), theme::BG4);
                        }
                        let (icon, color) = match b.kind {
                            HeaderButtonKind::Eye => (if b.on { Icon::Eye } else { Icon::EyeOff }, if b.on { theme::TEXT_DIM } else { theme::DANGER }),
                            HeaderButtonKind::Lock => (Icon::Lock, if b.on { theme::ACCENT } else { theme::TEXT_FAINT }),
                            _ => (Icon::SyncLock, if b.on { theme::TEXT_DIM } else { theme::TEXT_FAINT }),
                        };
                        icons::draw(p, b.rect.shrink(2.5), icon, color);
                    }
                }
            }
            if track.name != label && !track.name.is_empty() {
                let x = rect.left() + 36.0;
                let right = rect.right() - 4.0 - if row.kind == TrackKind::Video { 3.0 * 20.0 } else { 4.0 * 20.0 };
                let clip = Rect::from_min_max(pos2(x, rect.top()), pos2(right.max(x), rect.bottom()));
                let y = rect.top() + rect.height().min(26.0) / 2.0;
                p.with_clip_rect(clip.intersect(reg.headers)).text(pos2(x, y), Align2::LEFT_CENTER, &track.name, theme::body(11.0), theme::TEXT_DIM);
            }
        }
        let dy = reg.headers.top() + self.rows.divider - self.scroll_y;
        let d = Rect::from_min_size(pos2(reg.headers.left(), dy), vec2(HEADER_W, layout::DIVIDER));
        p.rect_filled(d, CornerRadius::ZERO, theme::BG0);
    }

    fn paint_ruler(&self, p: &Painter, cx: &AppCtx, reg: &Regions, map: TimeMap, rate: Rate) {
        let r = reg.ruler;
        p.rect_filled(r, CornerRadius::ZERO, theme::BG2);
        let ticks = geom::ruler_ticks(map.pps, rate, 96.0, 7.0);
        let step = (ticks.major_frames / ticks.minor_div).max(1);
        let f0 = map.time(r.left()).frame(rate).max(0);
        let f1 = map.time(r.right()).frame(rate) + 1;
        let mut f = (f0 / ticks.major_frames) * ticks.major_frames;
        let tick = Stroke::new(1.0, theme::TEXT_FAINT);
        let mut guard = 0;
        while f <= f1 && guard < 2000 {
            let x = map.x(Time::from_frames(f, rate)).round() + 0.5;
            if f % ticks.major_frames == 0 {
                p.vline(x, (r.bottom() - 11.0)..=r.bottom(), Stroke::new(1.0, theme::TEXT_DIM));
                p.text(pos2(x + 4.0, r.top() + 3.0), Align2::LEFT_TOP, Time::from_frames(f, rate).timecode(rate), theme::medium(10.0), theme::TEXT_FAINT);
            } else {
                p.vline(x, (r.bottom() - 5.0)..=r.bottom(), tick);
            }
            f += step;
            guard += 1;
        }
        // In/out bar.
        let s = cx.sequence();
        if s.mark_in.is_some() || s.mark_out.is_some() {
            let a = s.mark_in.map(|t| map.x(t)).unwrap_or(r.left() - 5.0).max(r.left() - 5.0);
            let b = s.mark_out.map(|t| map.x(t)).unwrap_or(r.right() + 5.0).min(r.right() + 5.0);
            if b > a {
                p.rect_filled(Rect::from_min_max(pos2(a, r.bottom() - 5.0), pos2(b, r.bottom())), CornerRadius::ZERO, theme::alpha(theme::ACCENT, 0.55));
            }
            let st = Stroke::new(1.5, theme::ACCENT);
            if let Some(t) = s.mark_in {
                let x = map.x(t);
                p.add(Shape::line(vec![pos2(x + 4.0, r.bottom() - 9.0), pos2(x, r.bottom() - 9.0), pos2(x, r.bottom())], st));
            }
            if let Some(t) = s.mark_out {
                let x = map.x(t);
                p.add(Shape::line(vec![pos2(x - 4.0, r.bottom() - 9.0), pos2(x, r.bottom() - 9.0), pos2(x, r.bottom())], st));
            }
        }
        // Sequence markers.
        let drag_marker = match &self.drag {
            Some(Drag::Marker { id, now, .. }) => Some((*id, *now)),
            _ => None,
        };
        let marker_x = |m: &Marker| {
            map.x(match drag_marker {
                Some((id, now)) if id == m.id => now,
                _ => m.time,
            })
        };
        for (mi, m) in s.markers.iter().enumerate() {
            let x = marker_x(m);
            let t = map.time(x);
            if x < r.left() - 60.0 || x > r.right() + 8.0 {
                continue;
            }
            let c = theme::marker_color(m.color);
            let y = r.top() + 16.0;
            if m.duration > Time::ZERO {
                let x2 = map.x(t + m.duration);
                p.rect_filled(Rect::from_min_max(pos2(x, y + 2.0), pos2(x2, y + 7.0)), CornerRadius::same(1), theme::alpha(c, 0.45));
            }
            let shape = vec![pos2(x - 4.5, y), pos2(x + 4.5, y), pos2(x + 4.5, y + 6.0), pos2(x, y + 10.5), pos2(x - 4.5, y + 6.0)];
            p.add(Shape::convex_polygon(shape, c, if cx.selection.marker == Some(m.id) { Stroke::new(1.0, Color32::WHITE) } else { Stroke::NONE }));
            // Names only where they fit before the next marker, so a zoomed-out ruler stays clean.
            let room = s.markers.get(mi + 1).map(marker_x).unwrap_or(f32::INFINITY) - (x + 7.0) - 6.0;
            if !m.name.is_empty() && room > 28.0 {
                let clip = Rect::from_min_max(pos2(x + 6.0, r.top()), pos2((x + 7.0 + room).min(r.right()), r.bottom())).intersect(r);
                p.with_clip_rect(clip).text(pos2(x + 7.0, y + 4.5), Align2::LEFT_CENTER, &m.name, theme::body(10.0), theme::alpha(c, 0.95));
            }
        }
        // Playhead head.
        let x = map.x(cx.playhead).round() + 0.5;
        if x >= r.left() - 8.0 && x <= r.right() + 8.0 {
            let top = r.top() + 15.0;
            let pts = vec![pos2(x - 6.5, top), pos2(x + 6.5, top), pos2(x + 6.5, r.bottom() - 7.0), pos2(x, r.bottom()), pos2(x - 6.5, r.bottom() - 7.0)];
            p.add(Shape::convex_polygon(pts, theme::ACCENT, Stroke::NONE));
        }
        p.hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, theme::LINE));
    }

    fn paint_corner(&self, ui: &egui::Ui, p: &Painter, reg: &Regions) {
        let r = reg.corner;
        // The background was painted before the timecode field (see `ui`), so it stays visible.
        let bx = r.right() - 4.0;
        let hover = ui.input(|i| i.pointer.hover_pos());
        for (i, (icon, on)) in [(Icon::Magnet, self.snapping), (Icon::Link, self.linked_selection)].into_iter().enumerate() {
            let b = Rect::from_min_size(pos2(bx - 24.0 * (i as f32 + 1.0), r.top() + 6.0), vec2(20.0, 20.0));
            if hover.map(|h| b.contains(h)).unwrap_or(false) {
                p.rect_filled(b, CornerRadius::same(3), theme::BG4);
            }
            icons::draw(p, b.shrink(3.0), icon, if on { theme::ACCENT } else { theme::TEXT_FAINT });
        }
        p.vline(r.right() - 0.5, r.y_range(), Stroke::new(1.0, theme::LINE));
    }

    fn paint_tools(&self, ui: &egui::Ui, p: &Painter, reg: &Regions) {
        p.rect_filled(reg.tools, CornerRadius::ZERO, theme::BG1);
        let hover = ui.input(|i| i.pointer.hover_pos());
        let mut y = reg.tools.top() + 6.0;
        for t in Tool::ALL {
            let r = Rect::from_min_size(pos2(reg.tools.left() + 3.0, y), vec2(TOOLBAR_W - 6.0, 24.0));
            let active = self.tool == t;
            if active {
                p.rect_filled(r, CornerRadius::same(3), theme::BG4);
            } else if hover.map(|h| r.contains(h)).unwrap_or(false) {
                p.rect_filled(r, CornerRadius::same(3), theme::BG3);
            }
            icons::draw(p, r.shrink2(vec2(5.0, 5.0)), t.icon(), if active { theme::ACCENT } else { theme::TEXT_DIM });
            y += 26.0;
            if matches!(t, Tool::TrackSelect | Tool::RateStretch | Tool::Razor | Tool::Slide | Tool::Zoom) {
                p.hline((r.left() + 4.0)..=(r.right() - 4.0), y + 1.5, Stroke::new(1.0, theme::LINE));
                y += 5.0;
            }
        }
    }

    fn paint_nav(&self, p: &Painter, cx: &AppCtx, reg: &Regions) {
        let r = reg.nav;
        p.rect_filled(r, CornerRadius::ZERO, theme::BG1);
        let (total, a, b) = self.nav_span(cx, reg);
        let w = r.width();
        let x = |s: f64| r.left() + (s / total) as f32 * w;
        let s = cx.sequence();
        // Sequence extent and markers, so the bar doubles as an overview.
        let end = x(s.duration().secs());
        p.rect_filled(Rect::from_min_max(pos2(r.left(), r.center().y - 1.0), pos2(end, r.center().y + 1.0)), CornerRadius::ZERO, theme::BG4);
        for m in &s.markers {
            let mx = x(m.time.secs());
            p.vline(mx, (r.top() + 3.0)..=(r.bottom() - 3.0), Stroke::new(1.0, theme::marker_color(m.color)));
        }
        let thumb = Rect::from_min_max(pos2(x(a), r.top() + 2.0), pos2(x(b).max(x(a) + 8.0), r.bottom() - 2.0));
        p.rect_filled(thumb, CornerRadius::same(4), Color32::from_white_alpha(28));
        p.rect_stroke(thumb, CornerRadius::same(4), Stroke::new(1.0, Color32::from_white_alpha(40)), StrokeKind::Inside);
        for gx in [thumb.left() + 3.0, thumb.right() - 3.0] {
            p.vline(gx, (thumb.top() + 2.0)..=(thumb.bottom() - 2.0), Stroke::new(1.5, theme::TEXT_DIM));
        }
        let ph = x(cx.playhead.secs());
        p.vline(ph, r.y_range(), Stroke::new(1.0, theme::ACCENT));
    }

    fn paint_zoom(&self, p: &Painter, reg: &Regions) {
        let r = reg.zoom.shrink2(vec2(10.0, 3.0));
        p.rect_filled(reg.zoom, CornerRadius::ZERO, theme::BG1);
        p.hline(r.x_range(), r.center().y, Stroke::new(2.0, theme::BG4));
        let (lo, hi) = (geom::MIN_PPS.ln(), geom::MAX_PPS.ln());
        let k = ((self.pps.ln() - lo) / (hi - lo)).clamp(0.0, 1.0) as f32;
        let x = r.left() + k * r.width();
        p.hline(r.left()..=x, r.center().y, Stroke::new(2.0, theme::TEXT_FAINT));
        p.circle_filled(pos2(x, r.center().y), 4.0, theme::TEXT_DIM);
    }

    fn paint_vscroll(&self, p: &Painter, reg: &Regions) {
        p.rect_filled(reg.vscroll, CornerRadius::ZERO, theme::BG1);
        let content = self.rows.total + 40.0;
        let view = reg.tracks.height();
        if content <= view {
            return;
        }
        let h = (view / content * view).max(20.0);
        let y = reg.vscroll.top() + self.scroll_y / content * view;
        let t = Rect::from_min_size(pos2(reg.vscroll.left() + 2.0, y), vec2(VSCROLL_W - 4.0, h));
        p.rect_filled(t, CornerRadius::same(3), Color32::from_white_alpha(40));
    }
}

fn drag_label(p: &Painter, at: Pos2, text: &str) {
    let g = p.layout_no_wrap(text.to_string(), theme::mono(11.0), theme::TEXT);
    let pos = at + vec2(14.0, 16.0);
    let r = Rect::from_min_size(pos, g.size() + vec2(12.0, 6.0));
    let lp = p.with_clip_rect(p.ctx().content_rect());
    lp.rect_filled(r, CornerRadius::same(3), Color32::from_rgba_unmultiplied(0x0a, 0x0a, 0x0b, 235));
    lp.rect_stroke(r, CornerRadius::same(3), Stroke::new(1.0, theme::LINE), StrokeKind::Inside);
    lp.galley(pos + vec2(6.0, 3.0), g, theme::TEXT);
}
