//! Curves editor: click to add a point, drag to move it, right-click a point to delete it.
//! The drawn line is `Curve::eval` (monotone cubic), the same math the renderer uses. Hue
//! curves (periodic) get a hue strip along the bottom.

use crate::panels::style;
use eframe::egui::{self, Color32, Id, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2, pos2, vec2};
use razor_core::Curve;

/// Points can't get closer than this in x (keeps the curve a function).
pub const MIN_GAP: f64 = 0.01;

/// Index of the point nearest `p` within `tol` (normalized units per axis).
pub fn hit_test(points: &[[f64; 2]], p: [f64; 2], tol: [f64; 2]) -> Option<usize> {
    points
        .iter()
        .enumerate()
        .filter(|(_, q)| (q[0] - p[0]).abs() <= tol[0] && (q[1] - p[1]).abs() <= tol[1])
        .min_by(|a, b| {
            let da = ((a.1[0] - p[0]) / tol[0]).powi(2) + ((a.1[1] - p[1]) / tol[1]).powi(2);
            let db = ((b.1[0] - p[0]) / tol[0]).powi(2) + ((b.1[1] - p[1]) / tol[1]).powi(2);
            da.total_cmp(&db)
        })
        .map(|(i, _)| i)
}

/// Add a point, keeping x sorted. None when it would sit on top of an existing point.
pub fn insert_point(points: &mut Vec<[f64; 2]>, p: [f64; 2]) -> Option<usize> {
    let p = [p[0].clamp(0.0, 1.0), p[1].clamp(0.0, 1.0)];
    if points.iter().any(|q| (q[0] - p[0]).abs() < MIN_GAP) {
        return None;
    }
    let i = points.partition_point(|q| q[0] < p[0]);
    points.insert(i, p);
    Some(i)
}

/// Move point `i` toward `p`, staying between its neighbours and inside 0..1. Returns where it
/// landed.
pub fn move_point(points: &mut [[f64; 2]], i: usize, p: [f64; 2]) -> [f64; 2] {
    let lo = if i == 0 { 0.0 } else { points[i - 1][0] + MIN_GAP };
    let hi = if i + 1 >= points.len() { 1.0 } else { points[i + 1][0] - MIN_GAP };
    let x = if lo <= hi { p[0].clamp(lo, hi) } else { points[i][0] };
    points[i] = [x, p[1].clamp(0.0, 1.0)];
    points[i]
}

/// Delete point `i`. A curve keeps at least two points.
pub fn remove_point(points: &mut Vec<[f64; 2]>, i: usize) -> bool {
    if points.len() <= 2 || i >= points.len() {
        return false;
    }
    points.remove(i);
    true
}

#[derive(Clone, Copy, Default)]
struct DragIdx(Option<usize>);

pub fn hue_color(h: f32) -> Color32 {
    let hsva = egui::ecolor::Hsva::new(h.rem_euclid(1.0), 0.85, 0.9, 1.0);
    Color32::from(hsva)
}

/// Where "no change" sits: the diagonal for tone curves, a flat line at `y` for curves whose
/// neutral is flat (hue curves, luma vs sat).
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Neutral {
    Diagonal,
    Flat(f64),
}

impl Neutral {
    /// Read the neutral from a descriptor's default curve.
    pub fn of(default: &Curve) -> Neutral {
        let p = &default.points;
        if p.len() >= 2 && p.iter().all(|q| (q[1] - p[0][1]).abs() < 1e-9) { Neutral::Flat(p[0][1]) } else { Neutral::Diagonal }
    }
}

/// The editor. Returns the edited curve when it changed this frame.
pub fn curve_editor(ui: &mut Ui, id: Id, curve: &Curve, size: Vec2, color: Color32, neutral: Neutral) -> (Response, Option<Curve>) {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let plot = if curve.periodic { Rect::from_min_max(rect.min, rect.max - vec2(0.0, 10.0)) } else { rect };
    let to_norm = |p: Pos2| [((p.x - plot.left()) / plot.width()) as f64, ((plot.bottom() - p.y) / plot.height()) as f64];
    let to_screen = |q: [f64; 2]| pos2(plot.left() + q[0] as f32 * plot.width(), plot.bottom() - q[1] as f32 * plot.height());
    let tol = [8.0 / plot.width().max(1.0) as f64, 8.0 / plot.height().max(1.0) as f64];
    let drag_id = id.with("curve_drag");
    let mut drag = ui.data(|d| d.get_temp::<DragIdx>(drag_id)).unwrap_or_default();
    let mut out: Option<Curve> = None;
    let hover_idx = resp.hover_pos().and_then(|p| hit_test(&curve.points, to_norm(p), tol));

    if resp.drag_started() {
        // Where the press happened, not where the drag got recognised a few pixels later.
        if let Some(p) = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos()) {
            let n = to_norm(p);
            drag.0 = hit_test(&curve.points, n, tol);
            if drag.0.is_none() {
                let mut c = curve.clone();
                drag.0 = insert_point(&mut c.points, n);
                if drag.0.is_some() {
                    out = Some(c);
                }
            }
        }
    }
    if resp.dragged() {
        if let (Some(i), Some(p)) = (drag.0, resp.interact_pointer_pos()) {
            let mut c = out.take().unwrap_or_else(|| curve.clone());
            if i < c.points.len() {
                move_point(&mut c.points, i, to_norm(p));
                if c != *curve {
                    out = Some(c);
                }
            }
        }
    }
    if resp.drag_stopped() {
        drag.0 = None;
    }
    if resp.clicked() && hover_idx.is_none() {
        if let Some(p) = resp.interact_pointer_pos() {
            let mut c = curve.clone();
            if insert_point(&mut c.points, to_norm(p)).is_some() {
                out = Some(c);
            }
        }
    }
    if resp.secondary_clicked() {
        if let Some(i) = hover_idx {
            let mut c = curve.clone();
            if remove_point(&mut c.points, i) {
                out = Some(c);
            }
        }
    }
    ui.data_mut(|d| d.insert_temp(drag_id, drag));

    if ui.is_rect_visible(rect) {
        let shown = out.as_ref().unwrap_or(curve);
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 2.0, style::well(ui));
        let grid = Stroke::new(1.0, style::line(ui).gamma_multiply(0.6));
        for k in 1..4 {
            let f = k as f32 / 4.0;
            p.vline(plot.left() + plot.width() * f, plot.y_range(), grid);
            p.hline(plot.x_range(), plot.top() + plot.height() * f, grid);
        }
        let reference = Stroke::new(1.0, style::dim(ui).gamma_multiply(0.5));
        match neutral {
            Neutral::Diagonal => {
                p.line_segment([plot.left_bottom(), plot.right_top()], reference);
            }
            Neutral::Flat(y) => {
                p.hline(plot.x_range(), plot.bottom() - y as f32 * plot.height(), reference);
            }
        }
        if shown.periodic {
            // Hue strip.
            let n = 48;
            let strip = Rect::from_min_max(pos2(rect.left(), plot.bottom() + 2.0), rect.max);
            let mut mesh = egui::Mesh::default();
            for i in 0..=n {
                let f = i as f32 / n as f32;
                let x = strip.left() + strip.width() * f;
                let col = hue_color(f);
                mesh.colored_vertex(pos2(x, strip.top()), col);
                mesh.colored_vertex(pos2(x, strip.bottom()), col);
                if i > 0 {
                    let b = (i * 2) as u32;
                    mesh.add_triangle(b - 2, b - 1, b);
                    mesh.add_triangle(b - 1, b, b + 1);
                }
            }
            p.add(egui::Shape::mesh(mesh));
        }
        let steps = (plot.width() / 2.0).clamp(16.0, 256.0) as usize;
        let pts: Vec<Pos2> = (0..=steps)
            .map(|i| {
                let x = i as f64 / steps as f64;
                to_screen([x, shown.eval(x).clamp(-0.05, 1.05)])
            })
            .collect();
        p.add(egui::Shape::line(pts, Stroke::new(1.6, color)));
        for (i, q) in shown.points.iter().enumerate() {
            let hot = Some(i) == hover_idx || Some(i) == drag.0;
            let c = to_screen(*q);
            p.circle_filled(c, if hot { 4.5 } else { 3.5 }, color);
            if hot {
                p.circle_stroke(c, 5.5, Stroke::new(1.0, Color32::WHITE));
            }
        }
    }
    (resp.on_hover_text("Click to add a point, drag to move, right-click a point to delete."), out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_keeps_order_and_refuses_stacking() {
        let mut p = vec![[0.0, 0.0], [1.0, 1.0]];
        assert_eq!(insert_point(&mut p, [0.5, 0.7]), Some(1));
        assert_eq!(insert_point(&mut p, [0.25, 0.2]), Some(1));
        assert_eq!(p.len(), 4);
        assert!(p.windows(2).all(|w| w[0][0] < w[1][0]));
        assert_eq!(insert_point(&mut p, [0.505, 0.1]), None);
        assert_eq!(insert_point(&mut p, [2.0, 3.0]), None, "clamped to x=1, which is taken");
    }

    #[test]
    fn move_stays_between_neighbours() {
        let mut p = vec![[0.0, 0.0], [0.5, 0.5], [1.0, 1.0]];
        let got = move_point(&mut p, 1, [0.99, 1.4]);
        assert!((got[0] - (1.0 - MIN_GAP)).abs() < 1e-12);
        assert_eq!(got[1], 1.0);
        let got = move_point(&mut p, 0, [-1.0, 0.3]);
        assert_eq!(got, [0.0, 0.3]);
    }

    #[test]
    fn hit_and_remove() {
        let mut p = vec![[0.0, 0.0], [0.5, 0.5], [1.0, 1.0]];
        assert_eq!(hit_test(&p, [0.51, 0.49], [0.03, 0.03]), Some(1));
        assert_eq!(hit_test(&p, [0.3, 0.9], [0.03, 0.03]), None);
        assert!(remove_point(&mut p, 1));
        assert!(!remove_point(&mut p, 0), "two points stay");
        // The edited curve still evaluates through its points.
        let c = Curve { points: vec![[0.0, 0.1], [0.4, 0.6], [1.0, 0.9]], periodic: false };
        assert!((c.eval(0.4) - 0.6).abs() < 1e-9);
        assert_eq!(Neutral::of(&Curve::identity()), Neutral::Diagonal);
        assert_eq!(Neutral::of(&Curve::flat(0.5)), Neutral::Flat(0.5));
    }
}
