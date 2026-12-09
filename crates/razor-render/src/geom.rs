//! Placement math for layers: how a source is sized to the frame (`fit`), and the affine map
//! from item coordinates to output pixels (position, scale, rotation, anchor). Pure functions,
//! unit tested.
//!
//! Coordinate conventions:
//! - Item frame: the rectangle the item occupies before its transform. Media and nested
//!   sequences get it from `fit`; titles, shapes, generators and adjustment layers use the
//!   whole canvas. Item coordinates (u, v) run 0..1 across it, (0, 0) top left.
//! - Output pixels: (0, 0) top left, y down. Rotation is clockwise on screen.

use razor_core::ResolvedEffect;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Fit {
    /// Whole source visible, letterboxed.
    Fit,
    /// Covers the frame, cropping the overflow.
    Fill,
    /// Squashed to the frame shape.
    Stretch,
    /// Native pixel size (one source pixel per sequence pixel).
    None,
}

impl Fit {
    pub fn parse(s: &str) -> Fit {
        match s {
            "fill" => Fit::Fill,
            "stretch" => Fit::Stretch,
            "none" => Fit::None,
            _ => Fit::Fit,
        }
    }
}

/// The intrinsic `razor.transform` values, normalized (percent turned into fractions).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Xf {
    pub fit: Fit,
    pub position: [f64; 2],
    /// Combined uniform scale times per-axis scale (1.0 = 100%).
    pub scale: [f64; 2],
    pub rotation_deg: f64,
    pub anchor: [f64; 2],
    /// Left, top, right, bottom as fractions of the item frame.
    pub crop: [f64; 4],
    pub flip_h: bool,
    pub flip_v: bool,
}

impl Default for Xf {
    fn default() -> Self {
        Xf { fit: Fit::Fit, position: [0.5, 0.5], scale: [1.0, 1.0], rotation_deg: 0.0, anchor: [0.5, 0.5], crop: [0.0; 4], flip_h: false, flip_v: false }
    }
}

impl Xf {
    pub fn from_effect(e: Option<&ResolvedEffect>) -> Xf {
        let Some(e) = e else { return Xf::default() };
        let get = |n: &str, d: f64| e.params.get(n).and_then(|v| v.as_f64()).unwrap_or(d);
        let v2 = |n: &str, d: [f64; 2]| e.params.get(n).map(|v| v.as_vec2()).unwrap_or(d);
        let s = get("scale", 100.0) / 100.0;
        Xf {
            fit: Fit::parse(e.params.get("fit").map(|v| v.as_str()).unwrap_or("fit")),
            position: v2("position", [0.5, 0.5]),
            scale: [s * get("scale_x", 100.0) / 100.0, s * get("scale_y", 100.0) / 100.0],
            rotation_deg: get("rotation", 0.0),
            anchor: v2("anchor", [0.5, 0.5]),
            crop: [
                (get("crop_left", 0.0) / 100.0).clamp(0.0, 1.0),
                (get("crop_top", 0.0) / 100.0).clamp(0.0, 1.0),
                (get("crop_right", 0.0) / 100.0).clamp(0.0, 1.0),
                (get("crop_bottom", 0.0) / 100.0).clamp(0.0, 1.0),
            ],
            flip_h: e.params.get("flip_h").map(|v| v.as_bool()).unwrap_or(false),
            flip_v: e.params.get("flip_v").map(|v| v.as_bool()).unwrap_or(false),
        }
    }
    /// True when this transform places the item frame exactly on the canvas frame.
    pub fn is_identity(&self) -> bool {
        self.position == [0.5, 0.5]
            && self.scale == [1.0, 1.0]
            && self.rotation_deg.rem_euclid(360.0) == 0.0
            && self.anchor == [0.5, 0.5]
            && self.crop == [0.0; 4]
            && !self.flip_h
            && !self.flip_v
    }
    /// Visible region of the item frame after cropping, (u0, v0, u1, v1).
    pub fn crop_rect(&self) -> [f64; 4] {
        let [l, t, r, b] = self.crop;
        [l, t, (1.0 - r).max(l), (1.0 - b).max(t)]
    }
}

/// Size of the item frame in output pixels for a source of `src` pixels (upright size, after
/// rotation). `canvas` is the output size and `px` output pixels per sequence pixel (preview
/// scale). `Fit::None` is one source pixel per sequence pixel at 100% scale (Premiere with
/// Scale to Frame Size off, what razor-prproj imports); fit uses min(canvas/src), fill max.
pub fn fit_size(fit: Fit, src: [f64; 2], canvas: [f64; 2], px: f64) -> [f64; 2] {
    let (sw, sh) = (src[0].max(1e-9), src[1].max(1e-9));
    match fit {
        Fit::Fit => {
            let k = (canvas[0] / sw).min(canvas[1] / sh);
            [sw * k, sh * k]
        }
        Fit::Fill => {
            let k = (canvas[0] / sw).max(canvas[1] / sh);
            [sw * k, sh * k]
        }
        Fit::Stretch => canvas,
        Fit::None => [sw * px, sh * px],
    }
}

/// px = [a b; c d] * (u, v) + (e, f)
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Affine {
    pub fn apply(&self, u: f64, v: f64) -> [f64; 2] {
        [self.a * u + self.b * v + self.e, self.c * u + self.d * v + self.f]
    }
    /// Output pixels per unit of u and v (lengths of the column vectors).
    pub fn axis_px(&self) -> [f64; 2] {
        [(self.a * self.a + self.c * self.c).sqrt(), (self.b * self.b + self.d * self.d).sqrt()]
    }
    pub fn identity_canvas(w: f64, h: f64) -> Affine {
        Affine { a: w, b: 0.0, c: 0.0, d: h, e: 0.0, f: 0.0 }
    }
}

/// Item coordinates to output pixels for an item frame of `frame` pixels on a `canvas`.
pub fn item_affine(xf: &Xf, frame: [f64; 2], canvas: [f64; 2]) -> Affine {
    let th = xf.rotation_deg.to_radians();
    let (s, c) = th.sin_cos();
    let sx = frame[0] * xf.scale[0];
    let sy = frame[1] * xf.scale[1];
    // local = ((u - ax) * sx, (v - ay) * sy); px = R * local + pos
    let (pa, pb, pc, pd) = (c * sx, -s * sy, s * sx, c * sy);
    let px = xf.position[0] * canvas[0];
    let py = xf.position[1] * canvas[1];
    let e = px - (pa * xf.anchor[0] + pb * xf.anchor[1]);
    let f = py - (pc * xf.anchor[0] + pd * xf.anchor[1]);
    Affine { a: pa, b: pb, c: pc, d: pd, e, f }
}

/// Intersection of two (x0, y0, x1, y1) rects; empty rects come back with x1 <= x0.
pub fn intersect(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

pub fn is_empty(r: [f64; 4]) -> bool {
    r[2] <= r[0] || r[3] <= r[1]
}

/// Mirror a rect inside the unit square.
pub fn flip_rect(r: [f64; 4], h: bool, v: bool) -> [f64; 4] {
    let (mut x0, mut y0, mut x1, mut y1) = (r[0], r[1], r[2], r[3]);
    if h {
        (x0, x1) = (1.0 - x1, 1.0 - x0);
    }
    if v {
        (y0, y1) = (1.0 - y1, 1.0 - y0);
    }
    [x0, y0, x1, y1]
}

/// Pixel bounds (x0, y0, x1, y1) of an item rect after the affine map.
pub fn bounds(m: &Affine, r: [f64; 4]) -> [f64; 4] {
    let pts = [m.apply(r[0], r[1]), m.apply(r[2], r[1]), m.apply(r[0], r[3]), m.apply(r[2], r[3])];
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in pts {
        b[0] = b[0].min(p[0]);
        b[1] = b[1].min(p[1]);
        b[2] = b[2].max(p[0]);
        b[3] = b[3].max(p[1]);
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 2], b: [f64; 2]) -> bool {
        (a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6
    }

    #[test]
    fn fit_and_fill_landscape_into_vertical() {
        let canvas = [1080.0, 1920.0];
        let fit = fit_size(Fit::Fit, [1920.0, 1080.0], canvas, 1.0);
        assert!(close(fit, [1080.0, 607.5]), "{fit:?}");
        let fill = fit_size(Fit::Fill, [1920.0, 1080.0], canvas, 1.0);
        assert!(close(fill, [3413.333333333333, 1920.0]), "{fill:?}");
        assert!(close(fit_size(Fit::Stretch, [1920.0, 1080.0], canvas, 1.0), canvas));
        assert!(close(fit_size(Fit::None, [640.0, 480.0], [540.0, 960.0], 0.5), [320.0, 240.0]));
    }

    #[test]
    fn default_transform_centers_the_frame() {
        let m = item_affine(&Xf::default(), [1080.0, 607.5], [1080.0, 1920.0]);
        assert!(close(m.apply(0.0, 0.0), [0.0, 656.25]));
        assert!(close(m.apply(1.0, 1.0), [1080.0, 1263.75]));
        assert!(close(m.apply(0.5, 0.5), [540.0, 960.0]));
    }

    #[test]
    fn rotation_is_clockwise_about_the_anchor() {
        let xf = Xf { rotation_deg: 90.0, ..Xf::default() };
        let m = item_affine(&xf, [100.0, 50.0], [1000.0, 1000.0]);
        // The center stays put.
        assert!(close(m.apply(0.5, 0.5), [500.0, 500.0]));
        // The right edge's middle (u=1) turns clockwise from east to south (y down).
        assert!(close(m.apply(1.0, 0.5), [500.0, 550.0]));
        // Anchor at the top-left corner pins that corner to the position.
        let xf = Xf { anchor: [0.0, 0.0], position: [0.25, 0.25], scale: [2.0, 2.0], ..Xf::default() };
        let m = item_affine(&xf, [100.0, 50.0], [1000.0, 1000.0]);
        assert!(close(m.apply(0.0, 0.0), [250.0, 250.0]));
        assert!(close(m.apply(1.0, 1.0), [450.0, 350.0]));
    }

    #[test]
    fn crop_and_flip_rects() {
        let xf = Xf { crop: [0.1, 0.2, 0.3, 0.0], ..Xf::default() };
        let r = xf.crop_rect();
        assert!((r[0] - 0.1).abs() < 1e-9 && (r[1] - 0.2).abs() < 1e-9 && (r[2] - 0.7).abs() < 1e-9 && (r[3] - 1.0).abs() < 1e-9);
        assert_eq!(flip_rect([0.1, 0.2, 0.3, 0.4], true, false), [0.7, 0.2, 0.9, 0.4]);
        assert!(is_empty(intersect([0.0, 0.0, 0.2, 0.2], [0.5, 0.5, 1.0, 1.0])));
    }

    #[test]
    fn transform_effect_parses_percentages() {
        use razor_core::{EffectId, Value};
        let mut params = std::collections::BTreeMap::new();
        params.insert("scale".to_string(), Value::Float(50.0));
        params.insert("scale_x".to_string(), Value::Float(200.0));
        params.insert("fit".to_string(), Value::Choice("fill".into()));
        params.insert("crop_left".to_string(), Value::Float(25.0));
        params.insert("flip_h".to_string(), Value::Bool(true));
        let e = ResolvedEffect { id: EffectId(1), kind: "razor.transform".into(), params, mask: None };
        let xf = Xf::from_effect(Some(&e));
        assert_eq!(xf.fit, Fit::Fill);
        assert_eq!(xf.scale, [1.0, 0.5]);
        assert_eq!(xf.crop[0], 0.25);
        assert!(xf.flip_h && !xf.is_identity());
        assert!(Xf::default().is_identity());
    }
}
