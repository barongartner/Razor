//! Stabilize: reads the camera path the analysis job wrote and works out, per frame, the
//! translate / rotate / zoom that moves the picture from the shaky path onto a smoothed one.
//!
//! The data file (written by razor-analysis on the helper) is JSON, either a plain array or an
//! object with the analysis frame size:
//!
//! ```json
//! [{"t": 0.0, "dx": 0.0, "dy": 0.0, "angle": 0.0, "zoom": 1.0}, ...]
//! {"width": 1080, "height": 1920, "frames": [{"t": 0.0, "dx": 0.0, ...}, ...]}
//! ```
//!
//! Each entry is the camera motion at media time `t` (seconds) relative to the first frame:
//! the picture content is displaced by `dx`, `dy` pixels, rotated by `angle` degrees (clockwise,
//! about the frame center) and scaled by `zoom`. With `width`/`height` the pixels are in that
//! analysis resolution and get rescaled to whatever size the effect renders at (preferred:
//! proxies and previews then line up). Without them, pixels are full-resolution pixels of the
//! frame the effect runs on.

use serde::Deserialize;

#[derive(Copy, Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Motion {
    pub t: f64,
    #[serde(default)]
    pub dx: f64,
    #[serde(default)]
    pub dy: f64,
    #[serde(default)]
    pub angle: f64,
    #[serde(default = "one")]
    pub zoom: f64,
}

fn one() -> f64 {
    1.0
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CameraPath {
    /// Sorted by `t`.
    pub frames: Vec<Motion>,
    /// Analysis frame size, when the file gave one.
    pub size: Option<(f64, f64)>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum FileFormat {
    Plain(Vec<Motion>),
    Sized { width: f64, height: f64, frames: Vec<Motion> },
}

impl CameraPath {
    pub fn parse(json: &str) -> anyhow::Result<CameraPath> {
        let (mut frames, size) = match serde_json::from_str::<FileFormat>(json)? {
            FileFormat::Plain(f) => (f, None),
            FileFormat::Sized { width, height, frames } => (frames, (width > 0.0 && height > 0.0).then_some((width, height))),
        };
        frames.retain(|m| m.t.is_finite() && m.dx.is_finite() && m.dy.is_finite() && m.angle.is_finite() && m.zoom.is_finite() && m.zoom > 0.0);
        frames.sort_by(|a, b| a.t.total_cmp(&b.t));
        Ok(CameraPath { frames, size })
    }

    /// Raw camera motion at `t`, linearly interpolated, held at the ends.
    pub fn raw_at(&self, t: f64) -> Motion {
        let f = &self.frames;
        match f.len() {
            0 => Motion { t, zoom: 1.0, ..Default::default() },
            1 => Motion { t, ..f[0] },
            _ => {
                if t <= f[0].t {
                    return Motion { t, ..f[0] };
                }
                if t >= f[f.len() - 1].t {
                    return Motion { t, ..f[f.len() - 1] };
                }
                let i = f.partition_point(|m| m.t <= t) - 1;
                let (a, b) = (&f[i], &f[i + 1]);
                let k = (t - a.t) / (b.t - a.t).max(1e-9);
                Motion {
                    t,
                    dx: a.dx + (b.dx - a.dx) * k,
                    dy: a.dy + (b.dy - a.dy) * k,
                    angle: a.angle + (b.angle - a.angle) * k,
                    zoom: a.zoom + (b.zoom - a.zoom) * k,
                }
            }
        }
    }

    /// Gaussian-smoothed camera path at `t` with standard deviation `sigma` seconds. Past the
    /// clip's ends the path is extended by point reflection, so a steady pan stays unbiased at
    /// the first and last frames instead of the smoothing dragging them toward the middle.
    pub fn smooth_at(&self, t: f64, sigma: f64) -> Motion {
        let f = &self.frames;
        if f.is_empty() || sigma <= 1e-6 {
            return self.raw_at(t);
        }
        let (lo_t, hi_t) = (t - 3.0 * sigma, t + 3.0 * sigma);
        let lo = f.partition_point(|m| m.t < lo_t);
        let hi = f.partition_point(|m| m.t <= hi_t);
        if lo >= hi {
            return self.raw_at(t);
        }
        let mut acc = [0.0f64; 5];
        let mut add = |mt: f64, dx: f64, dy: f64, an: f64, lz: f64| {
            let d = (mt - t) / sigma;
            let k = (-0.5 * d * d).exp();
            acc[0] += k;
            acc[1] += dx * k;
            acc[2] += dy * k;
            acc[3] += an * k;
            acc[4] += lz * k;
        };
        for m in &f[lo..hi] {
            add(m.t, m.dx, m.dy, m.angle, m.zoom.ln());
        }
        let (t0, t1) = (f[0].t, f[f.len() - 1].t);
        if lo_t < t0 {
            let a = end_anchor(f, true, sigma);
            for m in f[1..].iter().take_while(|m| m.t <= 2.0 * t0 - lo_t) {
                add(2.0 * t0 - m.t, 2.0 * a[0] - m.dx, 2.0 * a[1] - m.dy, 2.0 * a[2] - m.angle, 2.0 * a[3] - m.zoom.ln());
            }
        }
        if hi_t > t1 {
            let a = end_anchor(f, false, sigma);
            for m in f[..f.len() - 1].iter().rev().take_while(|m| m.t >= 2.0 * t1 - hi_t) {
                add(2.0 * t1 - m.t, 2.0 * a[0] - m.dx, 2.0 * a[1] - m.dy, 2.0 * a[2] - m.angle, 2.0 * a[3] - m.zoom.ln());
            }
        }
        let w = acc[0];
        Motion { t, dx: acc[1] / w, dy: acc[2] / w, angle: acc[3] / w, zoom: (acc[4] / w).exp() }
    }

    /// Average over the whole clip (the "locked" target: no camera motion at all).
    pub fn mean(&self) -> Motion {
        let f = &self.frames;
        if f.is_empty() {
            return Motion { zoom: 1.0, ..Default::default() };
        }
        let n = f.len() as f64;
        Motion {
            t: 0.0,
            dx: f.iter().map(|m| m.dx).sum::<f64>() / n,
            dy: f.iter().map(|m| m.dy).sum::<f64>() / n,
            angle: f.iter().map(|m| m.angle).sum::<f64>() / n,
            zoom: (f.iter().map(|m| m.zoom.ln()).sum::<f64>() / n).exp(),
        }
    }
}

/// Where the path is heading at one end: a least-squares line through the samples within
/// `span` seconds of that end, evaluated at the end. Reflecting around it (instead of around
/// the raw end sample) keeps one shaky end frame from biasing the smoothing.
fn end_anchor(f: &[Motion], start: bool, span: f64) -> [f64; 4] {
    let te = if start { f[0].t } else { f[f.len() - 1].t };
    let (mut n, mut sx, mut sxx) = (0.0, 0.0, 0.0);
    let mut sy = [0.0f64; 4];
    let mut sxy = [0.0f64; 4];
    let mut add = |m: &Motion| {
        let x = m.t - te;
        let v = [m.dx, m.dy, m.angle, m.zoom.ln()];
        n += 1.0;
        sx += x;
        sxx += x * x;
        for i in 0..4 {
            sy[i] += v[i];
            sxy[i] += x * v[i];
        }
    };
    let near = |m: &&Motion| (m.t - te).abs() <= span;
    if start {
        f.iter().take_while(near).for_each(&mut add);
    } else {
        f.iter().rev().take_while(near).for_each(&mut add);
    }
    let den = n * sxx - sx * sx;
    let mut out = [0.0; 4];
    for i in 0..4 {
        out[i] = if n >= 2.0 && den.abs() > 1e-12 {
            let b = (n * sxy[i] - sx * sy[i]) / den;
            (sy[i] - b * sx) / n
        } else {
            sy[i] / n.max(1.0)
        };
    }
    out
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Target {
    /// Follow a smoothed path (sigma in seconds).
    Smooth(f64),
    /// No camera motion at all.
    Locked,
}

/// Correction applied to the picture: content moves by (tx, ty) analysis pixels, rotates by
/// `angle` degrees about the center and scales by `zoom`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Correction {
    pub tx: f64,
    pub ty: f64,
    pub angle: f64,
    pub zoom: f64,
}

impl Correction {
    pub const IDENTITY: Correction = Correction { tx: 0.0, ty: 0.0, angle: 0.0, zoom: 1.0 };
}

pub fn correction(path: &CameraPath, t: f64, target: Target, strength: f64) -> Correction {
    let raw = path.raw_at(t);
    let goal = match target {
        Target::Smooth(sigma) => path.smooth_at(t, sigma),
        Target::Locked => path.mean(),
    };
    let k = strength.clamp(0.0, 1.0);
    Correction {
        tx: (goal.dx - raw.dx) * k,
        ty: (goal.dy - raw.dy) * k,
        angle: (goal.angle - raw.angle) * k,
        zoom: (goal.zoom / raw.zoom).powf(k),
    }
}

/// Smallest extra zoom so the corrected picture covers a w x h frame (pixels in the same units
/// as the correction).
pub fn cover_zoom(c: &Correction, w: f64, h: f64) -> f64 {
    let (s, co) = (-c.angle.to_radians()).sin_cos();
    let (hw, hh) = (w * 0.5, h * 0.5);
    let mut need = 1.0f64;
    for (cx, cy) in [(-hw, -hh), (hw, -hh), (-hw, hh), (hw, hh)] {
        let (x, y) = (cx - c.tx, cy - c.ty);
        let rx = co * x - s * y;
        let ry = s * x + co * y;
        need = need.max(rx.abs() / (hw * c.zoom)).max(ry.abs() / (hh * c.zoom));
    }
    need
}

/// Zoom that hides the moving edges for the whole clip (so the zoom doesn't pump).
pub fn clip_cover_zoom(path: &CameraPath, target: Target, strength: f64, w: f64, h: f64) -> f64 {
    path.frames.iter().map(|m| cover_zoom(&correction(path, m.t, target, strength), w, h)).fold(1.0, f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shaky() -> CameraPath {
        // A slow pan right (2 px per frame) with 6 px of up/down shake every other frame.
        let frames = (0..300)
            .map(|i| Motion {
                t: i as f64 / 30.0,
                dx: i as f64 * 2.0,
                dy: if i % 2 == 0 { 3.0 } else { -3.0 },
                angle: if i % 2 == 0 { 0.5 } else { -0.5 },
                zoom: 1.0,
            })
            .collect();
        CameraPath { frames, size: None }
    }

    #[test]
    fn parses_both_formats() {
        let a = CameraPath::parse(r#"[{"t": 0.5, "dx": 2, "dy": -1}, {"t": 0.0, "dx": 0, "dy": 0, "angle": 1.5, "zoom": 1.01}]"#).unwrap();
        assert_eq!(a.frames.len(), 2);
        assert_eq!(a.frames[0].t, 0.0);
        assert_eq!(a.frames[1].zoom, 1.0);
        assert_eq!(a.size, None);
        let b = CameraPath::parse(r#"{"width": 540, "height": 960, "frames": [{"t": 0, "dx": 1}]}"#).unwrap();
        assert_eq!(b.size, Some((540.0, 960.0)));
        assert!(CameraPath::parse("{\"nope\": 1}").is_err());
    }

    #[test]
    fn smoothing_removes_shake_but_keeps_the_pan() {
        let p = shaky();
        let t = 5.0;
        let s = p.smooth_at(t, 0.5);
        assert!(s.dy.abs() < 0.2, "shake left: {}", s.dy);
        assert!(s.angle.abs() < 0.05);
        assert!((s.dx - 300.0).abs() < 2.0, "pan lost: {}", s.dx);
        let c = correction(&p, t, Target::Smooth(0.5), 1.0);
        assert!((c.ty + 3.0).abs() < 0.3, "{c:?}");
        let half = correction(&p, t, Target::Smooth(0.5), 0.5);
        assert!((half.ty - c.ty * 0.5).abs() < 1e-9);
    }

    #[test]
    fn locked_cancels_all_motion() {
        let p = shaky();
        let m = p.mean();
        for t in [0.0, 1.0, 7.3] {
            let c = correction(&p, t, Target::Locked, 1.0);
            let raw = p.raw_at(t);
            assert!((raw.dx + c.tx - m.dx).abs() < 1e-9);
        }
    }

    #[test]
    fn cover_zoom_hides_edges() {
        assert!((cover_zoom(&Correction::IDENTITY, 1920.0, 1080.0) - 1.0).abs() < 1e-12);
        // 96 px shift on a 1920 frame needs 2 * 96 / 1920 = 10% more.
        let z = cover_zoom(&Correction { tx: 96.0, ty: 0.0, angle: 0.0, zoom: 1.0 }, 1920.0, 1080.0);
        assert!((z - 1.1).abs() < 1e-9, "{z}");
        // Rotation needs zoom too, more on a wide frame.
        let r = cover_zoom(&Correction { tx: 0.0, ty: 0.0, angle: 2.0, zoom: 1.0 }, 1920.0, 1080.0);
        let expected = (2.0f64.to_radians().cos()) + (2.0f64.to_radians().sin()) * 1920.0 / 1080.0;
        assert!((r - expected).abs() < 1e-9, "{r} vs {expected}");
        let all = clip_cover_zoom(&shaky(), Target::Smooth(0.5), 1.0, 1920.0, 1080.0);
        assert!(all > 1.0 && all < 1.03, "{all}");
    }

    #[test]
    fn pans_stay_unbiased_at_the_ends() {
        let p = shaky();
        for t in [0.0, 9.9667] {
            let s = p.smooth_at(t, 0.5);
            let raw = p.raw_at(t);
            assert!((s.dx - raw.dx).abs() < 1.0, "t {t}: smoothed {} raw {}", s.dx, raw.dx);
        }
    }
}
