//! Audio fader and meter. Both use the same dB scale (a broadcast-style piecewise curve with
//! unity at 80% of the travel), so the meter ticks line up with the fader marks.

use crate::panels::hooks::Meter;
use crate::panels::style;
use eframe::egui::{self, Color32, Id, Painter, Rect, Response, Sense, Stroke, Ui, pos2, vec2};

/// Bottom of the scale; anything at or below reads as -inf (silence).
pub const FLOOR_DB: f32 = -96.0;
pub const TOP_DB: f32 = 6.0;

/// (dB, position 0..1) knots, bottom to top.
const SCALE: [(f32, f32); 10] = [
    (FLOOR_DB, 0.0),
    (-60.0, 0.05),
    (-48.0, 0.12),
    (-36.0, 0.21),
    (-24.0, 0.34),
    (-18.0, 0.43),
    (-12.0, 0.54),
    (-6.0, 0.67),
    (0.0, 0.80),
    (TOP_DB, 1.0),
];

/// Marks drawn next to faders and meters.
pub const TICKS: [f32; 9] = [6.0, 0.0, -6.0, -12.0, -18.0, -24.0, -36.0, -48.0, -60.0];

pub fn db_to_pos(db: f32) -> f32 {
    if db.is_nan() || db <= FLOOR_DB {
        return 0.0;
    }
    if db >= TOP_DB {
        return 1.0;
    }
    let i = SCALE.iter().position(|k| k.0 >= db).unwrap_or(SCALE.len() - 1).max(1);
    let (a, b) = (SCALE[i - 1], SCALE[i]);
    a.1 + (db - a.0) / (b.0 - a.0) * (b.1 - a.1)
}

pub fn pos_to_db(pos: f32) -> f32 {
    if pos <= 0.0 {
        return FLOOR_DB;
    }
    if pos >= 1.0 {
        return TOP_DB;
    }
    let i = SCALE.iter().position(|k| k.1 >= pos).unwrap_or(SCALE.len() - 1).max(1);
    let (a, b) = (SCALE[i - 1], SCALE[i]);
    a.0 + (pos - a.1) / (b.1 - a.1) * (b.0 - a.0)
}

/// "-6.0", "+3.5", "-inf".
pub fn db_text(db: f32) -> String {
    if db <= FLOOR_DB + 0.05 {
        "-inf".to_string()
    } else if db > 0.05 {
        format!("+{db:.1}")
    } else {
        format!("{db:.1}")
    }
}

/// Round a dragged level to 0.1 dB, snapping to unity when close.
pub fn tidy_db(db: f32) -> f32 {
    if db.abs() < 0.25 {
        0.0
    } else if db <= FLOOR_DB + 0.5 {
        FLOOR_DB
    } else {
        (db * 10.0).round() / 10.0
    }
}

/// Paint dB tick labels in a narrow column, aligned to `track` (the fader travel).
/// A label that would crowd the one above it (short faders squeeze the low end) keeps its
/// tick but drops its number.
pub fn paint_scale(p: &Painter, col: Rect, track: Rect, color: Color32) {
    let mut last_y = f32::NEG_INFINITY;
    for db in TICKS {
        let y = track.bottom() - db_to_pos(db) * track.height();
        if y - last_y >= 12.0 {
            p.text(pos2(col.right() - 1.0, y), egui::Align2::RIGHT_CENTER, format!("{}", db as i32), egui::FontId::proportional(10.0), color);
            last_y = y;
        }
        p.hline(col.right()..=col.right() + 3.0, y, Stroke::new(1.0, color.gamma_multiply(0.6)));
    }
}

/// Vertical fader. Returns the new level while dragged (double-click: unity).
pub fn fader(ui: &mut Ui, id: Id, db: f32, size: egui::Vec2) -> (Response, Option<f32>) {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let travel = rect.shrink2(vec2(0.0, 6.0));
    let key = id.with("fader");
    let mut out = None;
    if resp.drag_started() {
        ui.data_mut(|d| d.insert_temp(key, db_to_pos(db)));
    }
    if resp.dragged() {
        let fine = if ui.input(|i| i.modifiers.shift) { 0.15 } else { 1.0 };
        let pos = ui.data(|d| d.get_temp::<f32>(key)).unwrap_or(db_to_pos(db)) - resp.drag_delta().y * fine / travel.height().max(1.0);
        let pos = pos.clamp(0.0, 1.0);
        ui.data_mut(|d| d.insert_temp(key, pos));
        let nd = tidy_db(pos_to_db(pos));
        if nd != db {
            out = Some(nd);
        }
    }
    if resp.double_clicked() && db != 0.0 {
        out = Some(0.0);
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let x = rect.center().x;
        p.rect_filled(Rect::from_center_size(pos2(x, travel.center().y), vec2(4.0, travel.height())), 2.0, style::well(ui));
        let unity = travel.bottom() - db_to_pos(0.0) * travel.height();
        p.hline(rect.left() + 2.0..=rect.right() - 2.0, unity, Stroke::new(1.0, style::line(ui)));
        let y = travel.bottom() - db_to_pos(out.unwrap_or(db)) * travel.height();
        let cap = Rect::from_center_size(pos2(x, y), vec2(rect.width() - 2.0, 12.0));
        let hot = resp.hovered() || resp.dragged();
        p.rect_filled(cap, 2.0, if hot { Color32::from_gray(200) } else { Color32::from_gray(165) });
        p.hline(cap.left() + 2.0..=cap.right() - 2.0, cap.center().y, Stroke::new(1.5, Color32::from_gray(40)));
    }
    (resp.on_hover_text("Drag (Shift: fine). Double-click: 0 dB."), out)
}

fn level_color(db: f32) -> Color32 {
    if db > -6.0 {
        style::BAD
    } else if db > -18.0 {
        style::WARN
    } else {
        style::GOOD
    }
}

/// Stereo meter bars in `rect` (same scale as the fader, `track` gives the travel).
pub fn paint_meter(p: &Painter, rect: Rect, travel: Rect, m: Option<&Meter>, bg: Color32) {
    let gap = 2.0;
    let bw = ((rect.width() - gap) / 2.0).max(1.0);
    for ch in 0..2 {
        let bar = Rect::from_min_size(pos2(rect.left() + ch as f32 * (bw + gap), travel.top()), vec2(bw, travel.height()));
        p.rect_filled(bar, 1.0, bg);
        let Some(m) = m else { continue };
        let lvl = db_to_pos(m.peak_db[ch]);
        if lvl > 0.0 {
            // Lit segments in their zone colors.
            for (lo, hi) in [(FLOOR_DB, -18.0f32), (-18.0, -6.0), (-6.0, TOP_DB)] {
                let (a, b) = (db_to_pos(lo), db_to_pos(hi).min(lvl));
                if b > a {
                    let seg = Rect::from_min_max(pos2(bar.left(), bar.bottom() - b * bar.height()), pos2(bar.right(), bar.bottom() - a * bar.height()));
                    p.rect_filled(seg, 0.0, level_color(hi - 0.01));
                }
            }
        }
        let hold = db_to_pos(m.hold_db[ch]);
        if hold > 0.0 {
            let y = bar.bottom() - hold * bar.height();
            p.hline(bar.x_range(), y, Stroke::new(1.5, level_color(m.hold_db[ch])));
        }
    }
    if let Some(m) = m {
        let light = Rect::from_min_size(pos2(rect.left(), rect.top()), vec2(rect.width(), 4.0));
        p.rect_filled(light, 1.0, if m.clipped { style::BAD } else { bg });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_round_trips_and_is_monotonic() {
        let mut last = -1.0;
        for i in 0..=1020 {
            let db = FLOOR_DB + i as f32 * 0.1;
            let pos = db_to_pos(db);
            assert!(pos >= last, "monotonic at {db}");
            last = pos;
            assert!((pos_to_db(pos) - db).abs() < 1e-3, "round trip at {db}");
        }
        assert_eq!(db_to_pos(0.0), 0.8);
        assert_eq!(db_to_pos(-200.0), 0.0);
        assert_eq!(db_to_pos(f32::NEG_INFINITY), 0.0);
        assert_eq!(db_to_pos(20.0), 1.0);
        assert_eq!(pos_to_db(0.0), FLOOR_DB);
    }

    #[test]
    fn text_and_tidy() {
        assert_eq!(db_text(-96.0), "-inf");
        assert_eq!(db_text(3.25), "+3.2");
        assert_eq!(db_text(-6.0), "-6.0");
        assert_eq!(tidy_db(0.2), 0.0);
        assert_eq!(tidy_db(-95.7), FLOOR_DB);
        assert_eq!(tidy_db(-12.34), -12.3);
    }
}
