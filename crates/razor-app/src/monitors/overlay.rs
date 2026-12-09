//! Geometry for the program monitor's on-screen transform handles: where an item's corners land
//! in the frame given `razor.transform` (fit, position, scale, rotation, anchor), and how a drag
//! turns back into parameter values. Frame coordinates are sequence pixels, y down.

/// The transform values the handles read and write.
#[derive(Clone, Debug, PartialEq)]
pub struct Xform {
    pub fit: String,
    /// Normalized frame position of the anchor.
    pub position: [f64; 2],
    /// Percent.
    pub scale: f64,
    pub scale_x: f64,
    pub scale_y: f64,
    /// Degrees, clockwise on screen.
    pub rotation: f64,
    /// Normalized point inside the item that sits at `position`.
    pub anchor: [f64; 2],
}

impl Default for Xform {
    fn default() -> Self {
        Xform { fit: "fit".into(), position: [0.5, 0.5], scale: 100.0, scale_x: 100.0, scale_y: 100.0, rotation: 0.0, anchor: [0.5, 0.5] }
    }
}

/// Size the media takes in the frame before scale: fit letterboxes, fill covers, stretch
/// matches the frame, none keeps pixel size.
pub fn base_size(fit: &str, media: [f64; 2], frame: [f64; 2]) -> [f64; 2] {
    let (mw, mh) = (media[0].max(1.0), media[1].max(1.0));
    match fit {
        "stretch" => frame,
        "none" => [mw, mh],
        "fill" => {
            let k = (frame[0] / mw).max(frame[1] / mh);
            [mw * k, mh * k]
        }
        _ => {
            let k = (frame[0] / mw).min(frame[1] / mh);
            [mw * k, mh * k]
        }
    }
}

pub fn size(x: &Xform, media: [f64; 2], frame: [f64; 2]) -> [f64; 2] {
    let b = base_size(&x.fit, media, frame);
    let s = x.scale / 100.0;
    [b[0] * s * x.scale_x / 100.0, b[1] * s * x.scale_y / 100.0]
}

pub fn pivot(x: &Xform, frame: [f64; 2]) -> [f64; 2] {
    [x.position[0] * frame[0], x.position[1] * frame[1]]
}

fn rotate(v: [f64; 2], deg: f64) -> [f64; 2] {
    let (s, c) = deg.to_radians().sin_cos();
    [v[0] * c - v[1] * s, v[0] * s + v[1] * c]
}

/// The whole layer, as a `part` of itself.
pub const WHOLE: [f64; 4] = [0.0, 0.0, 1.0, 1.0];

/// Item corners in frame pixels: top-left, top-right, bottom-right, bottom-left.
pub fn corners(x: &Xform, media: [f64; 2], frame: [f64; 2]) -> [[f64; 2]; 4] {
    part_corners(x, media, frame, WHOLE)
}

/// Corners of `part` (`[x0, y0, x1, y1]`, normalized inside the layer before the transform) in
/// frame pixels: where a title's text or a shape sits on its full-frame layer.
pub fn part_corners(x: &Xform, media: [f64; 2], frame: [f64; 2], part: [f64; 4]) -> [[f64; 2]; 4] {
    let sz = size(x, media, frame);
    let pv = pivot(x, frame);
    let local = [[part[0], part[1]], [part[2], part[1]], [part[2], part[3]], [part[0], part[3]]];
    local.map(|c| {
        let off = rotate([(c[0] - x.anchor[0]) * sz[0], (c[1] - x.anchor[1]) * sz[1]], x.rotation);
        [pv[0] + off[0], pv[1] + off[1]]
    })
}

/// Center of a quad from `part_corners`.
pub fn center(q: &[[f64; 2]; 4]) -> [f64; 2] {
    [(q[0][0] + q[2][0]) / 2.0, (q[0][1] + q[2][1]) / 2.0]
}

/// The rotation handle: `dist` frame pixels above the middle of the top edge, along the item's
/// own up direction.
pub fn rotate_handle(x: &Xform, media: [f64; 2], frame: [f64; 2], dist: f64) -> [f64; 2] {
    part_rotate_handle(x, media, frame, WHOLE, dist)
}

/// `rotate_handle` for the box around `part`.
pub fn part_rotate_handle(x: &Xform, media: [f64; 2], frame: [f64; 2], part: [f64; 4], dist: f64) -> [f64; 2] {
    let c = part_corners(x, media, frame, part);
    let mid = [(c[0][0] + c[1][0]) / 2.0, (c[0][1] + c[1][1]) / 2.0];
    let up = rotate([0.0, -dist], x.rotation);
    [mid[0] + up[0], mid[1] + up[1]]
}

/// Position after dragging by `d` frame pixels.
pub fn moved(x: &Xform, frame: [f64; 2], d: [f64; 2]) -> [f64; 2] {
    [x.position[0] + d[0] / frame[0].max(1.0), x.position[1] + d[1] / frame[1].max(1.0)]
}

/// Uniform scale after a corner drag from `from` to `to` (frame pixels), about the pivot.
pub fn scaled(x: &Xform, frame: [f64; 2], from: [f64; 2], to: [f64; 2]) -> f64 {
    let pv = pivot(x, frame);
    let d0 = ((from[0] - pv[0]).powi(2) + (from[1] - pv[1]).powi(2)).sqrt();
    let d1 = ((to[0] - pv[0]).powi(2) + (to[1] - pv[1]).powi(2)).sqrt();
    if d0 < 1e-6 {
        return x.scale;
    }
    (x.scale * d1 / d0).clamp(0.0, 10_000.0)
}

/// Rotation after dragging the handle from `from` to `to`. `snap` rounds to 15 degrees.
pub fn rotated(x: &Xform, frame: [f64; 2], from: [f64; 2], to: [f64; 2], snap: bool) -> f64 {
    let pv = pivot(x, frame);
    let a0 = (from[1] - pv[1]).atan2(from[0] - pv[0]);
    let a1 = (to[1] - pv[1]).atan2(to[0] - pv[0]);
    let mut d = (a1 - a0).to_degrees();
    while d > 180.0 {
        d -= 360.0;
    }
    while d < -180.0 {
        d += 360.0;
    }
    let r = x.rotation + d;
    if snap { (r / 15.0).round() * 15.0 } else { r }
}

/// Scale and position after a corner drag from `from` to `to` (frame pixels) about `about`
/// (frame pixels): the point at `about` stays put. About the pivot, the position doesn't change.
pub fn scaled_about(x: &Xform, frame: [f64; 2], about: [f64; 2], from: [f64; 2], to: [f64; 2]) -> (f64, [f64; 2]) {
    let d0 = ((from[0] - about[0]).powi(2) + (from[1] - about[1]).powi(2)).sqrt();
    let d1 = ((to[0] - about[0]).powi(2) + (to[1] - about[1]).powi(2)).sqrt();
    if d0 < 1e-6 || x.scale <= 0.0 {
        return (x.scale, x.position);
    }
    let scale = (x.scale * d1 / d0).clamp(0.0, 10_000.0);
    let k = scale / x.scale;
    let pv = pivot(x, frame);
    let npv = [about[0] + (pv[0] - about[0]) * k, about[1] + (pv[1] - about[1]) * k];
    (scale, [npv[0] / frame[0].max(1.0), npv[1] / frame[1].max(1.0)])
}

/// Rotation and position after dragging the rotate handle from `from` to `to` around `about`
/// (frame pixels). `snap` rounds the rotation to 15 degrees.
pub fn rotated_about(x: &Xform, frame: [f64; 2], about: [f64; 2], from: [f64; 2], to: [f64; 2], snap: bool) -> (f64, [f64; 2]) {
    let a0 = (from[1] - about[1]).atan2(from[0] - about[0]);
    let a1 = (to[1] - about[1]).atan2(to[0] - about[0]);
    let mut d = (a1 - a0).to_degrees();
    while d > 180.0 {
        d -= 360.0;
    }
    while d < -180.0 {
        d += 360.0;
    }
    let mut r = x.rotation + d;
    if snap {
        r = (r / 15.0).round() * 15.0;
    }
    let pv = pivot(x, frame);
    let v = rotate([pv[0] - about[0], pv[1] - about[1]], r - x.rotation);
    (r, [(about[0] + v[0]) / frame[0].max(1.0), (about[1] + v[1]) / frame[1].max(1.0)])
}

/// Point-in-quad test (convex, any winding).
pub fn inside(q: &[[f64; 2]; 4], p: [f64; 2]) -> bool {
    let mut sign = 0.0;
    for i in 0..4 {
        let a = q[i];
        let b = q[(i + 1) % 4];
        let cross = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        if cross.abs() < 1e-9 {
            continue;
        }
        if sign == 0.0 {
            sign = cross.signum();
        } else if cross.signum() != sign {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const HD: [f64; 2] = [1920.0, 1080.0];
    const VERT: [f64; 2] = [1080.0, 1920.0];

    fn close(a: [f64; 2], b: [f64; 2]) -> bool {
        (a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6
    }

    #[test]
    fn fit_and_fill() {
        // Wide footage in a vertical frame: fit letterboxes, fill crops to cover.
        assert_eq!(base_size("fit", HD, VERT), [1080.0, 607.5]);
        let f = base_size("fill", HD, VERT);
        assert!((f[0] - 1920.0 * 1920.0 / 1080.0).abs() < 1e-6 && f[1] == 1920.0);
        assert_eq!(base_size("stretch", HD, VERT), VERT);
        assert_eq!(base_size("none", HD, VERT), HD);
    }

    #[test]
    fn default_fills_hd_frame() {
        let c = corners(&Xform::default(), HD, HD);
        assert!(close(c[0], [0.0, 0.0]));
        assert!(close(c[2], [1920.0, 1080.0]));
    }

    #[test]
    fn rotation_is_clockwise_about_anchor() {
        let x = Xform { rotation: 90.0, ..Default::default() };
        let c = corners(&x, [100.0, 100.0], [100.0, 100.0]);
        // Top-left swings to the top-right corner.
        assert!(close(c[0], [100.0, 0.0]));
        assert!(inside(&c, [50.0, 50.0]));
        assert!(!inside(&c, [150.0, 50.0]));
    }

    #[test]
    fn drags_map_back_to_params() {
        let x = Xform::default();
        assert!(close(moved(&x, HD, [192.0, -108.0]), [0.6, 0.4]));
        // Corner dragged twice as far from the center doubles the scale.
        assert!((scaled(&x, HD, [1920.0, 1080.0], [960.0 + 1920.0, 540.0 + 1080.0]) - 200.0).abs() < 1e-9);
        // Handle dragged a quarter turn clockwise around the center.
        let r = rotated(&x, HD, [960.0, 0.0], [1920.0, 540.0], false);
        assert!((r - 90.0).abs() < 1e-9);
        assert_eq!(rotated(&x, HD, [960.0, 0.0], [1000.0, 10.0], true) % 15.0, 0.0);
    }

    #[test]
    fn a_part_scales_and_turns_about_its_own_center() {
        // A title's text in the lower third of a vertical frame (the layer is the frame).
        let x = Xform::default();
        let part = [0.25, 0.7, 0.75, 0.8];
        let q = part_corners(&x, VERT, VERT, part);
        assert!(close(q[0], [270.0, 1344.0]) && close(q[2], [810.0, 1536.0]));
        let c = center(&q);
        // Dragging the bottom-right corner twice as far from the text's center doubles the
        // scale and keeps the text where it was.
        let to = [c[0] + 2.0 * (q[2][0] - c[0]), c[1] + 2.0 * (q[2][1] - c[1])];
        let (s, pos) = scaled_about(&x, VERT, c, q[2], to);
        assert!((s - 200.0).abs() < 1e-9);
        let x2 = Xform { scale: s, position: pos, ..x.clone() };
        assert!(close(center(&part_corners(&x2, VERT, VERT, part)), c));
        // About the pivot, the position stays.
        let (_, pos) = scaled_about(&x, VERT, pivot(&x, VERT), [1080.0, 1920.0], [1620.0, 2880.0]);
        assert!(close(pos, x.position));
        // A quarter turn about the text's center leaves the center where it was.
        let (r, pos) = rotated_about(&x, VERT, c, [c[0], c[1] - 100.0], [c[0] + 100.0, c[1]], false);
        assert!((r - 90.0).abs() < 1e-9);
        let x3 = Xform { rotation: r, position: pos, ..x };
        assert!(close(center(&part_corners(&x3, VERT, VERT, part)), c));
    }

    #[test]
    fn rotate_handle_sits_above_top_edge() {
        let h = rotate_handle(&Xform::default(), HD, HD, 50.0);
        assert!(close(h, [960.0, -50.0]));
    }
}
