//! Round controls: the rotation dial (drag around it, turns accumulate past 360) and the pan
//! knob (drag up or down, double-click centers).

use crate::panels::style;
use eframe::egui::{self, Color32, Id, Response, Sense, Stroke, Ui, Vec2, vec2};
use std::f32::consts::{PI, TAU};

/// Screen angle (radians, clockwise from straight up) of `d` from the center.
fn screen_angle(d: Vec2) -> f32 {
    d.x.atan2(-d.y)
}

/// Unwrap a jump between two angles so a drag across the top doesn't snap back 360.
pub fn unwrap_delta(prev: f32, now: f32) -> f32 {
    let mut d = now - prev;
    while d > PI {
        d -= TAU;
    }
    while d < -PI {
        d += TAU;
    }
    d
}

/// Rotation dial. `deg` is clockwise degrees. Returns the new value while dragged.
pub fn angle_dial(ui: &mut Ui, id: Id, deg: f64, size: f32) -> (Response, Option<f64>) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click_and_drag());
    let c = rect.center();
    let mut out = None;
    let last_id = id.with("dial_last");
    if resp.drag_started() {
        if let Some(p) = resp.interact_pointer_pos() {
            ui.data_mut(|d| d.insert_temp(last_id, (screen_angle(p - c), deg)));
        }
    }
    if resp.dragged() {
        if let (Some(p), Some((last, acc))) = (resp.interact_pointer_pos(), ui.data(|d| d.get_temp::<(f32, f64)>(last_id))) {
            let now = screen_angle(p - c);
            let fine = if ui.input(|i| i.modifiers.shift) { 0.1 } else { 1.0 };
            let acc = acc + (unwrap_delta(last, now) as f64).to_degrees() * fine;
            ui.data_mut(|d| d.insert_temp(last_id, (now, acc)));
            let v = acc.round();
            if v != deg {
                out = Some(v);
            }
        }
    }
    if resp.double_clicked() && deg != 0.0 {
        out = Some(0.0);
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let r = size * 0.5 - 1.5;
        p.circle_filled(c, r, style::well(ui));
        p.circle_stroke(c, r, Stroke::new(1.0, style::line(ui)));
        let a = (out.unwrap_or(deg) as f32).to_radians();
        let tip = c + vec2(a.sin(), -a.cos()) * (r - 2.0);
        p.line_segment([c, tip], Stroke::new(1.6, if resp.hovered() || resp.dragged() { style::ACCENT } else { style::text(ui) }));
        p.circle_filled(c, 1.8, style::dim(ui));
    }
    (resp.on_hover_text("Drag around to rotate (Shift: fine). Double-click: 0."), out)
}

/// Pan knob. `v` runs -1 (left) to 1 (right). Returns the new value while dragged.
pub fn pan_knob(ui: &mut Ui, id: Id, v: f32, size: f32) -> (Response, Option<f32>) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click_and_drag());
    let start_id = id.with("knob");
    let mut out = None;
    if resp.drag_started() {
        ui.data_mut(|d| d.insert_temp(start_id, (v, 0.0f32)));
    }
    if resp.dragged() {
        let (s, acc) = ui.data(|d| d.get_temp::<(f32, f32)>(start_id)).unwrap_or((v, 0.0));
        let fine = if ui.input(|i| i.modifiers.shift) { 0.1 } else { 1.0 };
        let acc = acc + (resp.drag_delta().x - resp.drag_delta().y) * fine;
        ui.data_mut(|d| d.insert_temp(start_id, (s, acc)));
        let nv = ((s + acc / 100.0) * 100.0).round() / 100.0;
        let nv = nv.clamp(-1.0, 1.0);
        if nv != v {
            out = Some(nv);
        }
    }
    if resp.double_clicked() && v != 0.0 {
        out = Some(0.0);
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let c = rect.center();
        let r = size * 0.5 - 2.0;
        let val = out.unwrap_or(v);
        p.circle_filled(c, r, style::well(ui));
        // 270 degree sweep, center straight up.
        let ang = |t: f32| t * 0.75 * PI;
        let arc = |from: f32, to: f32, col: Color32, w: f32| {
            let n = 16;
            let pts: Vec<egui::Pos2> = (0..=n)
                .map(|i| {
                    let a = from + (to - from) * i as f32 / n as f32;
                    c + vec2(a.sin(), -a.cos()) * (r - 1.0)
                })
                .collect();
            p.add(egui::Shape::line(pts, Stroke::new(w, col)));
        };
        arc(ang(-1.0), ang(1.0), style::line(ui), 1.5);
        if val != 0.0 {
            arc(0.0, ang(val), style::ACCENT, 2.2);
        }
        let a = ang(val);
        p.line_segment([c, c + vec2(a.sin(), -a.cos()) * (r - 3.0)], Stroke::new(1.5, style::text(ui)));
    }
    (resp, out)
}

/// "Left 30", "Center", "Right 100".
pub fn pan_text(v: f32) -> String {
    let n = (v * 100.0).round() as i32;
    match n {
        0 => "Center".to_string(),
        n if n < 0 => format!("Left {}", -n),
        n => format!("Right {n}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwrap_crosses_the_top() {
        let a = 179f32.to_radians();
        let b = (-179f32).to_radians();
        assert!((unwrap_delta(a, b).to_degrees() - 2.0).abs() < 1e-3);
        assert!((unwrap_delta(b, a).to_degrees() + 2.0).abs() < 1e-3);
    }

    #[test]
    fn pan_labels() {
        assert_eq!(pan_text(0.0), "Center");
        assert_eq!(pan_text(-0.3), "Left 30");
        assert_eq!(pan_text(1.0), "Right 100");
    }
}
