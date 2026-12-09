//! Color wheel for lift, gamma, gain and offset. The puck is the wheel's Vec2 offset: x is the
//! blue/yellow (Cb) axis, y the red/cyan (Cr) axis, screen up is +y, so the wheel reads like a
//! vectorscope. Drag anywhere on the wheel to push the puck (Shift: fine), double-click to
//! center it.

use crate::panels::style;
use eframe::egui::{self, Color32, Id, Pos2, Response, Sense, Stroke, Ui, Vec2, vec2};

/// Color shown at chroma offset (cb, cr) on a mid-gray, Rec.709.
pub fn chroma_color(cb: f32, cr: f32, y: f32) -> Color32 {
    let r = y + 1.5748 * cr;
    let g = y - 0.1873 * cb - 0.4681 * cr;
    let b = y + 1.8556 * cb;
    let u = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgb(u(r), u(g), u(b))
}

/// Puck position after a drag of `delta` pixels on a wheel of radius `radius`, limited to the
/// unit disc scaled by `limit`.
pub fn push_puck(v: [f64; 2], delta: Vec2, radius: f32, limit: f64, fine: bool) -> [f64; 2] {
    let k = if fine { 0.1 } else { 1.0 } * limit / radius.max(1.0) as f64;
    let mut x = v[0] + delta.x as f64 * k;
    let mut y = v[1] - delta.y as f64 * k;
    let len = (x * x + y * y).sqrt();
    if len > limit {
        x *= limit / len;
        y *= limit / len;
    }
    [x, y]
}

/// The wheel. `v` is the offset, `limit` the largest offset length (the param's max).
pub fn color_wheel(ui: &mut Ui, id: Id, v: [f64; 2], limit: f64, diameter: f32) -> (Response, Option<[f64; 2]>) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::click_and_drag());
    let c = rect.center();
    let r = diameter * 0.5 - 2.0;
    let limit = if limit > 0.0 { limit } else { 1.0 };
    let mut out = None;
    if resp.dragged() {
        let fine = ui.input(|i| i.modifiers.shift);
        let start = ui.data(|d| d.get_temp::<[f64; 2]>(id.with("wheel"))).unwrap_or(v);
        let nv = push_puck(start, resp.drag_delta(), r, limit, fine);
        ui.data_mut(|d| d.insert_temp(id.with("wheel"), nv));
        if nv != v {
            out = Some(nv);
        }
    } else {
        ui.data_mut(|d| d.remove::<[f64; 2]>(id.with("wheel")));
    }
    if resp.double_clicked() && v != [0.0, 0.0] {
        out = Some([0.0, 0.0]);
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        // Disc: a fan of colored triangles, gray in the middle.
        let n = 48;
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(c, Color32::from_gray(96));
        for i in 0..=n {
            let a = std::f32::consts::TAU * i as f32 / n as f32;
            let (s, co) = a.sin_cos();
            mesh.colored_vertex(c + vec2(co, -s) * r, chroma_color(co * 0.22, s * 0.22, 0.42));
            if i > 0 {
                mesh.add_triangle(0, i as u32, i as u32 + 1);
            }
        }
        p.add(egui::Shape::mesh(mesh));
        p.circle_stroke(c, r, Stroke::new(1.0, style::line(ui)));
        let cross = Stroke::new(1.0, Color32::from_black_alpha(70));
        p.line_segment([c - vec2(r, 0.0), c + vec2(r, 0.0)], cross);
        p.line_segment([c - vec2(0.0, r), c + vec2(0.0, r)], cross);
        let shown = out.unwrap_or(v);
        let puck: Pos2 = c + vec2(shown[0] as f32, -(shown[1] as f32)) * (r / limit as f32);
        if shown != [0.0, 0.0] {
            p.line_segment([c, puck], Stroke::new(1.0, Color32::from_white_alpha(120)));
        }
        p.circle_stroke(puck, 5.0, Stroke::new(2.0, Color32::WHITE));
        p.circle_stroke(puck, 6.5, Stroke::new(1.0, Color32::from_black_alpha(160)));
    }
    (resp.on_hover_text("Drag to push the color (Shift: fine). Double-click to reset."), out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn puck_moves_and_stays_inside() {
        let v = push_puck([0.0, 0.0], vec2(10.0, -10.0), 50.0, 1.0, false);
        assert!((v[0] - 0.2).abs() < 1e-6 && (v[1] - 0.2).abs() < 1e-6, "screen up is +y: {v:?}");
        let v = push_puck([0.9, 0.0], vec2(500.0, 0.0), 50.0, 1.0, false);
        assert!((v[0] - 1.0).abs() < 1e-9 && v[1].abs() < 1e-9);
        let fine = push_puck([0.0, 0.0], vec2(10.0, 0.0), 50.0, 1.0, true);
        assert!((fine[0] - 0.02).abs() < 1e-9);
    }

    #[test]
    fn wheel_colors_point_the_right_way() {
        // +Cr is red, +Cb is blue.
        let red = chroma_color(0.0, 0.3, 0.5);
        assert!(red.r() > red.g() && red.r() > red.b());
        let blue = chroma_color(0.3, 0.0, 0.5);
        assert!(blue.b() > blue.r() && blue.b() > blue.g());
    }
}
