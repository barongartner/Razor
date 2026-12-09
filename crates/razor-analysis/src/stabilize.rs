//! Stabilization: turn vid.stab's frame-to-frame camera motion (from `vidstabdetect`, read
//! back through `vidstabtransform`'s `global_motions.trf` debug file on the helper) into the
//! per-frame correction razor-fx applies (`formats::StabFrame`).
//!
//! vid.stab conventions, checked on the helper with synthetic shake (a crop window moved by
//! known amounts over a still photo, and a known `rotate`):
//! - `x`, `y`: how far the **camera** moved since the previous frame, in analysis pixels
//!   (+x: camera right, so the picture slid left).
//! - `alpha`: how far the **picture** turned clockwise since the previous frame, radians.
//!
//! The camera path is the running sum of those; a Gaussian low-pass of it is the smooth path
//! the viewer should see (pans and slow moves survive, shake doesn't). The correction is the
//! difference, scaled to original pixels, plus one zoom for the whole clip that hides the
//! moving borders.

use crate::formats::StabFrame;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    pub x: f64,
    pub y: f64,
    pub alpha: f64,
}

/// Parse `global_motions.trf`: one line per frame, `<n> <x> <y> <alpha> <zoom> <extra>`, with
/// `#` comment lines in between.
pub fn parse_global_motions(text: &str) -> Vec<Motion> {
    text.lines()
        .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| {
            let f: Vec<f64> = l.split_whitespace().filter_map(|v| v.parse().ok()).collect();
            (f.len() >= 4).then(|| Motion { x: f[1], y: f[2], alpha: f[3] })
        })
        .collect()
}

/// Presentation times from `ffprobe -show_entries packet=pts_time` (decode order, so sorted
/// here). `start` is subtracted so 0 is media time 0.
pub fn parse_pts(text: &str, start: f64) -> Vec<f64> {
    let mut v: Vec<f64> = text.lines().filter_map(|l| l.trim().trim_end_matches(',').parse::<f64>().ok()).collect();
    v.sort_by(|a, b| a.total_cmp(b));
    v.dedup();
    v.into_iter().map(|t| t - start).collect()
}

/// Smooth camera path: a Gaussian blur of the path. Near the first and last `3 sigma` frames
/// the window is cut off at the clip edge and renormalised, so the smooth path there is the
/// weighted mean of the frames that exist. Shake at the edges is removed as well as in the
/// middle; a pan that runs into the edge lags by up to about 0.8 sigma frames of its motion
/// there, which the clip's zoom then covers.
///
/// Tried and dropped on the synthetic shake test (40 px at 1.3 Hz plus 25 px at 0.7 Hz):
/// mirror padding (wrong when the clip starts mid-swing), point reflection (wrong when it ends
/// on a peak), a Gaussian-weighted local line fit (follows the shake at the edges) and linear
/// extrapolation of the smooth path (runs away on slow sway: 60 px off, zoom 1.23).
fn gaussian_smooth(v: &[f64], sigma: f64) -> Vec<f64> {
    let n = v.len();
    if sigma <= 0.0 || n < 3 {
        return v.to_vec();
    }
    let r = (sigma * 3.0).ceil() as usize;
    let k: Vec<f64> = (0..=2 * r).map(|j| (-0.5 * ((j as f64 - r as f64) / sigma).powi(2)).exp()).collect();
    (0..n)
        .map(|i| {
            let (mut s, mut w) = (0.0, 0.0);
            for (j, kw) in k.iter().enumerate() {
                let idx = i as i64 + j as i64 - r as i64;
                if idx >= 0 && (idx as usize) < n {
                    s += kw * v[idx as usize];
                    w += kw;
                }
            }
            s / w
        })
        .collect()
}

/// Corrections for every frame.
///
/// - `motions`: per-frame motion (frame 0 first; its motion is ignored).
/// - `times`: media time of each frame (falls back to `index / fps` when shorter).
/// - `analysis_w/h`: size vid.stab saw; `out_w/h`: upright size of the original media.
/// - `smoothing`: Gaussian sigma of the smooth camera path, seconds (0.33 is a gentle
///   handheld look; 1.0 is close to a tripod).
/// - `max_zoom`: cap on the border-hiding zoom (borders show beyond it rather than cropping
///   away half the picture).
#[allow(clippy::too_many_arguments)]
pub fn corrections(motions: &[Motion], times: &[f64], fps: f64, analysis_w: u32, analysis_h: u32, out_w: u32, out_h: u32, smoothing: f64, max_zoom: f64) -> Vec<StabFrame> {
    let n = motions.len();
    if n == 0 {
        return Vec::new();
    }
    let (mut px, mut py, mut pa) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
    for i in 1..n {
        px[i] = px[i - 1] + motions[i].x;
        py[i] = py[i - 1] + motions[i].y;
        pa[i] = pa[i - 1] + motions[i].alpha;
    }
    let sigma_frames = smoothing * fps.max(1.0);
    let (sx, sy, sa) = (gaussian_smooth(&px, sigma_frames), gaussian_smooth(&py, sigma_frames), gaussian_smooth(&pa, sigma_frames));
    let kx = out_w as f64 / analysis_w.max(1) as f64;
    let ky = out_h as f64 / analysis_h.max(1) as f64;
    let (w, h) = (out_w.max(1) as f64, out_h.max(1) as f64);
    let mut frames: Vec<StabFrame> = (0..n)
        .map(|i| {
            let t = times.get(i).copied().unwrap_or(i as f64 / fps.max(1.0));
            StabFrame {
                t: (t * 1e6).round() / 1e6,
                dx: (px[i] - sx[i]) * kx,
                dy: (py[i] - sy[i]) * ky,
                angle: (sa[i] - pa[i]).to_degrees(),
                zoom: 1.0,
            }
        })
        .collect();
    // One zoom for the clip: enough to cover the worst frame's shift and turn.
    let mut need: f64 = 1.0;
    for f in &frames {
        let th = f.angle.to_radians().abs();
        let rot = (th.cos() + (h / w) * th.sin()).max(th.cos() + (w / h) * th.sin());
        let shift = 2.0 * (f.dx.abs() / w).max(f.dy.abs() / h);
        need = need.max(rot + shift);
    }
    let zoom = need.min(max_zoom.max(1.0));
    for f in frames.iter_mut() {
        f.zoom = (zoom * 10_000.0).round() / 10_000.0;
        f.dx = (f.dx * 100.0).round() / 100.0;
        f.dy = (f.dy * 100.0).round() / 100.0;
        f.angle = (f.angle * 10_000.0).round() / 10_000.0;
    }
    frames
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_trf() {
        let t = "0 0 0 0 0 1\n# no fields\n0 10.02 -9.43 -0.0067 0.13 0\n#\t\t 15.5 2\n";
        let m = parse_global_motions(t);
        assert_eq!(m.len(), 2);
        assert_eq!(m[1], Motion { x: 10.02, y: -9.43, alpha: -0.0067 });
        assert_eq!(parse_pts("0.066\n0.000\n0.033\n", 0.0), vec![0.0, 0.033, 0.066]);
    }

    #[test]
    fn cancels_jitter_keeps_pan() {
        // Camera pans right 2 px a frame with +-5 px jitter on alternate frames.
        let n = 120;
        let mut m = vec![Motion::default(); n];
        let mut pos = vec![0.0f64; n];
        for i in 0..n {
            pos[i] = 2.0 * i as f64 + if i % 2 == 1 { 5.0 } else { 0.0 };
        }
        for i in 1..n {
            m[i].x = pos[i] - pos[i - 1];
        }
        let c = corrections(&m, &[], 30.0, 960, 540, 1920, 1080, 0.33, 1.3);
        // Away from the ends, the corrected camera position (pos - correction/scale) moves 2 px a
        // frame with the jitter gone.
        for i in 30..90 {
            let fixed = pos[i] - c[i].dx / 2.0;
            let next = pos[i + 1] - c[i + 1].dx / 2.0;
            assert!(((next - fixed) - 2.0).abs() < 0.2, "frame {i}: {}", next - fixed);
        }
        // Odd frames are pushed back left by about the jitter (scaled x2 to original pixels).
        assert!((c[61].dx - 5.0).abs() < 1.0, "{}", c[61].dx);
        assert!(c[0].zoom > 1.0 && c[0].zoom < 1.05);
        assert_eq!(c[45].t, 1.5);
    }

    #[test]
    fn pure_pan_is_left_alone() {
        // A steady pan (3 px right, 1 px up a frame) needs no correction away from the clip
        // edges, and at the edges lags by at most 0.8 sigma frames of its motion.
        let m: Vec<Motion> = (0..90).map(|i| Motion { x: if i == 0 { 0.0 } else { 3.0 }, y: -1.0, alpha: 0.0 }).collect();
        let c = corrections(&m, &[], 30.0, 960, 540, 960, 540, 0.33, 1.3);
        let sigma = 0.33 * 30.0;
        for (i, f) in c.iter().enumerate() {
            if (30..60).contains(&i) {
                assert!(f.dx.abs() < 0.02 && f.dy.abs() < 0.02, "frame {i}: {f:?}");
            }
            assert!(f.dx.abs() <= 3.0 * 0.8 * sigma + 0.5 && f.dy.abs() <= 0.8 * sigma + 0.5, "frame {i}: {f:?}");
        }
    }

    #[test]
    fn rotation_sign() {
        // The picture turns clockwise 0.01 rad on frame 50 and stays there: the correction turns
        // it back counterclockwise (negative degrees) right after the jump.
        let mut m = vec![Motion::default(); 100];
        m[50].alpha = 0.01;
        let c = corrections(&m, &[], 30.0, 960, 540, 960, 540, 0.33, 1.3);
        assert!(c[51].angle < -0.1, "{}", c[51].angle);
        assert!(c[49].angle > 0.1, "{}", c[49].angle);
    }
}
