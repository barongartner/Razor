//! The virtual camera. From wanted centers (one per sampled frame) to a smooth crop path:
//!
//! - **Follow**: the camera center has to stay within a corridor around the subject (the dead
//!   zone). The shortest path through that corridor (a taut string) holds perfectly still
//!   whenever it can and pans in straight lines otherwise, like an operator would. Then the pan
//!   speed is capped and every corner gets eased.
//! - **Tripod**: the longest holds that keep the subject in the safe zone, joined by single
//!   ease-in-out moves.
//!
//! Each shot (between scene cuts) is solved on its own, so the camera jumps at a cut instead of
//! panning across it. Units: normalized source coordinates, seconds of source time.

use crate::analysis::SubjectAnalysis;
use crate::subject::{ShotTargets, shot_targets};
use crate::track::build_tracks;
use crate::{CameraMode, ReframeOptions, SubjectPick};
use razor_core::{Interp, Time};

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct CameraSample {
    /// Source seconds.
    pub t: f64,
    /// Crop center, normalized source coordinates.
    pub cx: f64,
    pub cy: f64,
    /// 1 = the crop that just fills the canvas; 2 = half as wide and tall.
    pub zoom: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CameraShot {
    pub start: f64,
    pub end: f64,
    pub samples: Vec<CameraSample>,
    pub pick: SubjectPick,
    /// Share of the shot's sampled frames with a real detection of the subject.
    pub coverage: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CameraPath {
    /// Crop size at zoom 1, normalized to the source (`[0.316, 1.0]` for 16:9 to 9:16).
    pub crop: [f64; 2],
    pub shots: Vec<CameraShot>,
}

impl CameraPath {
    /// The shot containing source time `t` (the first or last one outside the path).
    pub fn shot_index(&self, t: f64) -> usize {
        let i = self.shots.partition_point(|s| s.start <= t);
        i.saturating_sub(1).min(self.shots.len().saturating_sub(1))
    }
    /// Camera at source time `t`, interpolated inside its shot.
    pub fn at(&self, t: f64) -> CameraSample {
        let Some(shot) = self.shots.get(self.shot_index(t)) else {
            return CameraSample { t, cx: 0.5, cy: 0.5, zoom: 1.0 };
        };
        let s = &shot.samples;
        let i = s.partition_point(|c| c.t <= t);
        if i == 0 {
            return CameraSample { t, ..s[0] };
        }
        if i >= s.len() {
            return CameraSample { t, ..s[s.len() - 1] };
        }
        let (a, b) = (&s[i - 1], &s[i]);
        let k = (t - a.t) / (b.t - a.t).max(1e-12);
        let l = |x: f64, y: f64| x + (y - x) * k;
        CameraSample { t, cx: l(a.cx, b.cx), cy: l(a.cy, b.cy), zoom: l(a.zoom, b.zoom) }
    }
    /// Crop rectangle `[x, y, w, h]` (normalized source) at source time `t`.
    pub fn crop_at(&self, t: f64) -> [f64; 4] {
        let c = self.at(t);
        let (w, h) = (self.crop[0] / c.zoom, self.crop[1] / c.zoom);
        [c.cx - w / 2.0, c.cy - h / 2.0, w, h]
    }
}

/// Crop size at zoom 1 for a source of upright size `src` on a canvas of `canvas`, with the
/// media scaled to fill (cover) the canvas.
pub fn fill_crop(src: (u32, u32), canvas: (u32, u32)) -> [f64; 2] {
    let (sw, sh) = (src.0.max(1) as f64, src.1.max(1) as f64);
    let (cw, ch) = (canvas.0.max(1) as f64, canvas.1.max(1) as f64);
    let f = (cw / sw).max(ch / sh);
    [(cw / (f * sw)).min(1.0), (ch / (f * sh)).min(1.0)]
}

/// Gaussian smoothing with `sigma` in samples; the ends are held.
pub fn gaussian(v: &[f64], sigma: f64) -> Vec<f64> {
    if sigma < 0.3 || v.len() < 3 {
        return v.to_vec();
    }
    let r = (sigma * 3.0).ceil() as isize;
    let k: Vec<f64> = (-r..=r).map(|i| (-0.5 * (i as f64 / sigma).powi(2)).exp()).collect();
    let n = v.len() as isize;
    (0..n)
        .map(|i| {
            let (mut a, mut w) = (0.0, 0.0);
            for (j, kj) in (-r..=r).zip(&k) {
                let idx = (i + j).clamp(0, n - 1) as usize;
                a += v[idx] * kj;
                w += kj;
            }
            a / w
        })
        .collect()
}

/// Shortest path through the corridor `lo[i] <= y <= hi[i]` at times `t[i]`, with free ends.
/// It holds still wherever one level fits and moves in straight lines between the corridor's
/// corners otherwise (the string-pulling funnel algorithm, restarted at each bend).
pub fn taut_string(t: &[f64], lo: &[f64], hi: &[f64]) -> Vec<f64> {
    let n = t.len();
    if n == 0 {
        return Vec::new();
    }
    // Free start: hold the first level for as long as the corridor allows.
    let (mut a, mut ia, mut b, mut ib) = (lo[0], 0, hi[0], 0);
    let mut first: Option<(usize, f64)> = None;
    for i in 1..n {
        if lo[i] > b {
            first = Some((ib, b));
            break;
        }
        if hi[i] < a {
            first = Some((ia, a));
            break;
        }
        if lo[i] >= a {
            a = lo[i];
            ia = i;
        }
        if hi[i] <= b {
            b = hi[i];
            ib = i;
        }
    }
    let Some((k0, y0)) = first else {
        // One level fits the whole shot: the most central one.
        let mut mids: Vec<f64> = (0..n).map(|i| (lo[i] + hi[i]) / 2.0).collect();
        mids.sort_by(f64::total_cmp);
        return vec![mids[n / 2].clamp(a, b); n];
    };
    let mut verts = vec![(0usize, y0)];
    if k0 > 0 {
        verts.push((k0, y0));
    }
    let (mut k, mut y) = (k0, y0);
    while k < n - 1 {
        let (mut lmax, mut il) = (f64::NEG_INFINITY, k);
        let (mut umin, mut iu) = (f64::INFINITY, k);
        let mut bend = None;
        for i in k + 1..n {
            let dt = (t[i] - t[k]).max(1e-12);
            let sl = (lo[i] - y) / dt;
            let su = (hi[i] - y) / dt;
            if sl > umin {
                bend = Some((iu, hi[iu]));
                break;
            }
            if su < lmax {
                bend = Some((il, lo[il]));
                break;
            }
            if sl >= lmax {
                lmax = sl;
                il = i;
            }
            if su <= umin {
                umin = su;
                iu = i;
            }
        }
        // Free end: leave flat as soon as the corridor lets it.
        let next = bend.unwrap_or(if lmax > 0.0 {
            (il, lo[il])
        } else if umin < 0.0 {
            (iu, hi[iu])
        } else {
            (n - 1, y)
        });
        verts.push(next);
        (k, y) = next;
    }
    let mut out = vec![0.0; n];
    for w in verts.windows(2) {
        let ((i0, y0), (i1, y1)) = (w[0], w[1]);
        for i in i0..=i1 {
            let k = if i1 > i0 { (t[i] - t[i0]) / (t[i1] - t[i0]).max(1e-12) } else { 0.0 };
            out[i] = y0 + (y1 - y0) * k;
        }
    }
    if verts.len() == 1 {
        out.fill(y0);
    }
    out
}

/// Cap the speed at `vmax` per second without lagging: the mean of a forward-limited and a
/// backward-limited copy (each step of either moves at most `vmax * dt`).
pub fn limit_speed(v: &[f64], dt: f64, vmax: f64) -> Vec<f64> {
    let n = v.len();
    if n < 2 || vmax <= 0.0 {
        return v.to_vec();
    }
    let step = vmax * dt;
    let mut f = v.to_vec();
    for i in 1..n {
        f[i] = v[i].clamp(f[i - 1] - step, f[i - 1] + step);
    }
    let mut b = v.to_vec();
    for i in (0..n - 1).rev() {
        b[i] = v[i].clamp(b[i + 1] - step, b[i + 1] + step);
    }
    f.iter().zip(&b).map(|(x, y)| (x + y) / 2.0).collect()
}

/// Locked-off camera: holds still on the subject, and when the subject leaves the safe zone
/// (`|want - hold| > half`) makes one ease-in-out move, centered on that moment, to where the
/// subject is about to settle (`ease` seconds later), then holds again. No new move starts
/// before the last one ends. `valid` is the camera's allowed range per sample; `speed` caps
/// the peak speed of a move.
pub fn tripod(t: &[f64], want: &[f64], half: &[f64], valid: &[(f64, f64)], speed: f64, ease: f64) -> Vec<f64> {
    let n = t.len();
    if n == 0 {
        return Vec::new();
    }
    let at = |i: usize| want[i].clamp(valid[i].0, valid[i].1.max(valid[i].0));
    let t0 = t[0];
    // Moves: (start, end, from, to), in time order and never overlapping. Starts and ends land
    // on samples (the clip's frames), so a move is exactly one eased keyframe pair.
    let mut moves: Vec<(f64, f64, f64, f64)> = Vec::new();
    let mut hold = at(0);
    let mut busy_until = t0;
    for i in 0..n {
        if t[i] < busy_until || (at(i) - hold).abs() <= half[i] {
            continue;
        }
        // Follow the subject while it keeps going this way (up to 3 s): the move lands where
        // it settles and lasts about as long as its own motion, so the camera doesn't step
        // behind a subject that's still moving.
        let dir = (at(i) - hold).signum();
        let mut k = i;
        while k + 1 < n && t[k + 1] - t[i] <= 3.0 && (at(k + 1) - at(k)) * dir > 0.01 * half[k] {
            k += 1;
        }
        let to = at(k);
        // EaseInOut peaks at about 1.72x its average speed.
        let d = ease.max(1.72 * (to - hold).abs() / speed.max(1e-9)).max(t[k] - t[i] + ease / 2.0);
        // Centered on the subject's own motion (on the jump itself for a sudden one).
        let want_s = (t[i] - (d - (t[k] - t[i])) / 2.0).max(busy_until).max(t0);
        let si = t.partition_point(|&x| x < want_s - 1e-9).min(n - 1);
        let ei = t.partition_point(|&x| x < t[si] + d - 1e-9).min(n - 1);
        if ei <= si {
            // No room left in the shot: cut straight to the new spot.
            moves.push((t[si], t[si], hold, to));
        } else {
            moves.push((t[si], t[ei], hold, to));
        }
        hold = to;
        busy_until = t[ei.max(si)];
    }
    let mut out = Vec::with_capacity(n);
    let mut m = 0;
    let mut level = at(0);
    for &ti in t {
        while m < moves.len() && ti >= moves[m].1 {
            level = moves[m].3;
            m += 1;
        }
        let v = match moves.get(m) {
            Some(&(s, e, from, to)) if ti > s => from + (to - from) * Interp::EaseInOut.ease((ti - s) / (e - s)),
            _ => level,
        };
        out.push(v);
    }
    out
}

/// Solve one axis of one shot. `want` is the wanted center, `ext` the subject's size and
/// `crop` the crop size on this axis (per sample, after zoom), `conf` how sure each wanted
/// center is.
#[allow(clippy::too_many_arguments)]
fn solve_axis(t: &[f64], want: &[f64], ext: &[f64], crop: &[f64], conf: &[f64], opts: &ReframeOptions, crop1: f64, hz: f64) -> Vec<f64> {
    let n = t.len();
    if crop.iter().all(|&c| c >= 0.999) {
        return vec![0.5; n];
    }
    let zone = match opts.mode {
        CameraMode::Follow => opts.dead_zone,
        CameraMode::Tripod => opts.safe_zone,
    };
    let (mut lo, mut hi, mut half, mut valid) = (vec![0.0; n], vec![0.0; n], vec![0.0; n], vec![(0.0, 0.0); n]);
    for i in 0..n {
        let (vmin, vmax) = (crop[i] / 2.0, (1.0 - crop[i] / 2.0).max(crop[i] / 2.0));
        // A subject that fits the crop may only drift as far as it can without being cut (but
        // the camera still gets a little slack, or it would chase every twitch). One bigger
        // than the crop can't be kept whole: the plain zone applies.
        let fit = if ext[i] < crop[i] { ((crop[i] - ext[i].max(0.0)) / 2.0).max(0.05 * crop[i]) } else { f64::INFINITY };
        // Unsure targets get a wider corridor, so the camera doesn't chase noise.
        half[i] = (zone.clamp(0.0, 1.0) * crop[i] / 2.0).min(fit) + (1.0 - conf[i].clamp(0.0, 1.0)) * 0.2 * crop[i];
        let (a, b) = ((want[i] - half[i]).clamp(vmin, vmax), (want[i] + half[i]).clamp(vmin, vmax));
        lo[i] = a.min(b);
        hi[i] = a.max(b);
        valid[i] = (vmin, vmax);
    }
    let vmax = opts.max_speed.max(0.01) * crop1;
    let path = match opts.mode {
        CameraMode::Follow => {
            let p = taut_string(t, &lo, &hi);
            let p = limit_speed(&p, 1.0 / hz, vmax);
            gaussian(&p, opts.ease.max(0.0) / 3.0 * hz)
        }
        CameraMode::Tripod => tripod(t, want, &half, &valid, vmax, opts.ease.max(0.05)),
    };
    path.iter().zip(crop).map(|(&p, &c)| p.clamp(c / 2.0, 1.0 - c / 2.0)).collect()
}

/// Shot boundaries in `[range.0, range.1)`: the analysis cuts (if wanted) plus `opts.cuts`.
pub fn shot_bounds(a: &SubjectAnalysis, opts: &ReframeOptions, range: (f64, f64)) -> Vec<f64> {
    let mut cuts: Vec<f64> = opts.cuts.iter().map(|t| t.secs()).collect();
    if opts.detected_cuts {
        cuts.extend(a.cuts.iter().map(|t| t.secs()));
    }
    cuts.retain(|&c| c > range.0 + 1e-6 && c < range.1 - 1e-6);
    cuts.sort_by(f64::total_cmp);
    cuts.dedup_by(|x, y| (*x - *y).abs() < 0.05);
    let mut b = vec![range.0];
    b.extend(cuts);
    b.push(range.1);
    b
}

/// Solve the camera for source range `range` (seconds) with crop size `crop` at zoom 1,
/// sampled at `hz` per second.
pub fn solve(a: &SubjectAnalysis, opts: &ReframeOptions, crop: [f64; 2], range: (f64, f64), hz: f64) -> CameraPath {
    let hz = hz.clamp(1.0, 120.0);
    let n = (((range.1 - range.0) * hz).ceil() as usize + 1).max(2);
    let dt = (range.1 - range.0) / (n - 1) as f64;
    let times: Vec<f64> = (0..n).map(|i| range.0 + i as f64 * dt).collect();
    solve_at(a, opts, crop, &times)
}

/// Solve the camera at exactly these source times (seconds, any order): a clip's frames, so
/// every hold and move starts and ends on a frame and the keyframes can match it exactly.
pub fn solve_at(a: &SubjectAnalysis, opts: &ReframeOptions, crop: [f64; 2], times: &[f64]) -> CameraPath {
    let mut times: Vec<f64> = times.iter().copied().filter(|t| t.is_finite()).collect();
    times.sort_by(f64::total_cmp);
    times.dedup_by(|x, y| (*x - *y).abs() < 1e-9);
    if times.is_empty() {
        return CameraPath { crop, shots: Vec::new() };
    }
    // The end is exclusive and `shot_bounds` drops cuts within 1e-6 of it, so leave room for a
    // cut that lands exactly on the last time (a clip ending one frame past a scene cut).
    let range = (times[0], times[times.len() - 1] + 1e-3);
    let bounds = shot_bounds(a, opts, range);
    let cut_times: Vec<Time> = bounds[1..bounds.len() - 1].iter().map(|&s| Time::from_secs(s)).collect();
    let tracks = build_tracks(a, &cut_times);
    let mut shots = Vec::new();
    for w in bounds.windows(2) {
        let (s0, s1) = (w[0], w[1]);
        let ta = times.partition_point(|&x| x < s0);
        let tb = times.partition_point(|&x| x < s1);
        if tb <= ta {
            continue;
        }
        let t: Vec<f64> = times[ta..tb].to_vec();
        let n = t.len();
        // Samples per second, for the smoothing widths.
        let hz = if n > 1 { ((n - 1) as f64 / (t[n - 1] - t[0]).max(1e-9)).clamp(1.0, 240.0) } else { 30.0 };
        // Sampled frames in this shot; a shot too short to hold one borrows the nearest frame.
        let fa = a.frames.partition_point(|f| f.t.secs() < s0);
        let fb = a.frames.partition_point(|f| f.t.secs() < s1);
        let frames = if fb > fa {
            fa..fb
        } else if a.frames.is_empty() {
            0..0
        } else {
            let mid = (s0 + s1) / 2.0;
            let j = (0..a.frames.len()).min_by(|&x, &y| (a.frames[x].t.secs() - mid).abs().total_cmp(&(a.frames[y].t.secs() - mid).abs())).unwrap();
            j..j + 1
        };
        let ShotTargets { targets, pick, coverage } = shot_targets(a, &tracks, frames, opts.subject, (crop[0], crop[1]));
        // Wanted centers on the grid (linear between sampled frames, held past the ends).
        let interp = |f: &dyn Fn(&crate::subject::Target) -> f64| -> Vec<f64> {
            t.iter()
                .map(|&ti| {
                    if targets.is_empty() {
                        return 0.5;
                    }
                    let i = targets.partition_point(|x| x.t <= ti);
                    if i == 0 {
                        return f(&targets[0]);
                    }
                    if i >= targets.len() {
                        return f(&targets[targets.len() - 1]);
                    }
                    let (p, q) = (&targets[i - 1], &targets[i]);
                    let k = (ti - p.t) / (q.t - p.t).max(1e-12);
                    f(p) + (f(q) - f(p)) * k
                })
                .collect()
        };
        let sm = opts.smooth.max(0.0) * hz;
        let wx = gaussian(&interp(&|x| x.x), sm);
        let wy = gaussian(&interp(&|x| x.y), sm);
        let conf = interp(&|x| if targets.is_empty() { 0.0 } else { x.conf });
        let zoom: Vec<f64> = match opts.zoom {
            Some(z) if z.max > 1.0 => {
                let hh = gaussian(&interp(&|x| x.h), hz);
                let lz: Vec<f64> = hh.iter().map(|&h| (z.fill * crop[1] / h.max(0.01)).clamp(1.0, z.max).ln()).collect();
                let lz = gaussian(&lz, hz);
                let lo: Vec<f64> = lz.iter().map(|v| (v - 0.08).max(0.0)).collect();
                let hi: Vec<f64> = lz.iter().map(|v| (v + 0.08).min(z.max.ln())).collect();
                let p = limit_speed(&taut_string(&t, &lo, &hi), 1.0 / hz, 0.25);
                gaussian(&p, opts.ease.max(0.2) / 2.0 * hz).iter().map(|v| v.exp()).collect()
            }
            _ => vec![1.0; n],
        };
        let cw: Vec<f64> = zoom.iter().map(|z| crop[0] / z).collect();
        let ch: Vec<f64> = zoom.iter().map(|z| crop[1] / z).collect();
        let ew = gaussian(&interp(&|x| x.w), sm);
        let eh = gaussian(&interp(&|x| x.h), sm);
        let cx = solve_axis(&t, &wx, &ew, &cw, &conf, opts, crop[0], hz);
        let cy = solve_axis(&t, &wy, &eh, &ch, &conf, opts, crop[1], hz);
        let samples = (0..n).map(|i| CameraSample { t: t[i], cx: cx[i], cy: cy[i], zoom: zoom[i] }).collect();
        shots.push(CameraShot { start: s0, end: s1, samples, pick, coverage });
    }
    CameraPath { crop, shots }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::testing::*;

    fn grid(n: usize, hz: f64) -> Vec<f64> {
        (0..n).map(|i| i as f64 / hz).collect()
    }

    #[test]
    fn taut_string_holds_then_pans_straight() {
        // Subject still at 0.3 for 2 s, then walks to 0.7 over 2 s, then still. Corridor +-0.05.
        let t = grid(181, 30.0);
        let x: Vec<f64> = t.iter().map(|&s| if s < 2.0 { 0.3 } else if s < 4.0 { 0.3 + 0.2 * (s - 2.0) } else { 0.7 }).collect();
        let lo: Vec<f64> = x.iter().map(|v| v - 0.05).collect();
        let hi: Vec<f64> = x.iter().map(|v| v + 0.05).collect();
        let p = taut_string(&t, &lo, &hi);
        for i in 0..t.len() {
            assert!(p[i] >= lo[i] - 1e-9 && p[i] <= hi[i] + 1e-9, "left the corridor at {}", t[i]);
        }
        // Perfectly still at both ends, a single straight pan in the middle.
        assert!(p[..50].iter().all(|v| (v - p[0]).abs() < 1e-12));
        assert!(p[150..].iter().all(|v| (v - p[180]).abs() < 1e-12));
        let speeds: Vec<f64> = p.windows(2).map(|w| (w[1] - w[0]) * 30.0).filter(|v| v.abs() > 1e-9).collect();
        let (smin, smax) = speeds.iter().fold((f64::MAX, f64::MIN), |a, &v| (a.0.min(v), a.1.max(v)));
        assert!(smax - smin < 1e-6, "pan speed should be constant: {smin}..{smax}");
        assert!(smax <= 0.2 + 1e-9);
        // Its total travel is no more than the subject's.
        let travel: f64 = p.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
        assert!(travel <= 0.4 + 1e-9);
    }

    #[test]
    fn taut_string_jitter_stays_still() {
        // Detector jitter of +-0.02 inside a +-0.05 dead zone: the camera must not move at all.
        let t = grid(300, 30.0);
        let x: Vec<f64> = (0..300).map(|i| 0.5 + 0.02 * ((i * 7919 % 13) as f64 / 6.0 - 1.0)).collect();
        let lo: Vec<f64> = x.iter().map(|v| v - 0.05).collect();
        let hi: Vec<f64> = x.iter().map(|v| v + 0.05).collect();
        let p = taut_string(&t, &lo, &hi);
        assert!(p.iter().all(|v| (v - p[0]).abs() < 1e-12));
    }

    #[test]
    fn taut_string_zigzag_corridor() {
        // A corridor that forces up, down, up: the path stays inside and bends only at corners.
        let t = grid(400, 30.0);
        let x: Vec<f64> = t.iter().map(|&s| 0.5 + 0.25 * (s * 1.3).sin()).collect();
        let lo: Vec<f64> = x.iter().map(|v| v - 0.04).collect();
        let hi: Vec<f64> = x.iter().map(|v| v + 0.04).collect();
        let p = taut_string(&t, &lo, &hi);
        for i in 0..t.len() {
            assert!(p[i] >= lo[i] - 1e-9 && p[i] <= hi[i] + 1e-9, "left the corridor at {}: {} not in {}..{}", t[i], p[i], lo[i], hi[i]);
        }
        let travel: f64 = p.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
        let want: f64 = x.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
        assert!(travel < want, "{travel} vs {want}");
    }

    #[test]
    fn speed_limit_is_centered() {
        // A step from 0.2 to 0.8 at t = 2 with a 0.3/s limit: a ramp centered on the step.
        let t = grid(121, 30.0);
        let v: Vec<f64> = t.iter().map(|&s| if s < 2.0 { 0.2 } else { 0.8 }).collect();
        let p = limit_speed(&v, 1.0 / 30.0, 0.3);
        for w in p.windows(2) {
            assert!((w[1] - w[0]).abs() * 30.0 <= 0.3 + 1e-9);
        }
        assert!((p[60] - 0.5).abs() < 0.02, "midpoint at the step: {}", p[60]);
    }

    #[test]
    fn tripod_holds_and_eases() {
        // Subject at 0.3, steps to 0.6 at t = 3, back to 0.35 at t = 6. Safe zone +-0.08.
        let t = grid(271, 30.0);
        let x: Vec<f64> = t.iter().map(|&s| if s < 3.0 { 0.3 } else if s < 6.0 { 0.6 } else { 0.35 }).collect();
        // A little jitter inside the safe zone must not move it.
        let x: Vec<f64> = x.iter().enumerate().map(|(i, v)| v + 0.03 * ((i * 7919 % 13) as f64 / 6.0 - 1.0)).collect();
        let p = tripod(&t, &x, &vec![0.08; t.len()], &vec![(0.0, 1.0); t.len()], 0.5, 0.6);
        let x0 = x[0];
        // Dead still through the jitter, then on the new spot and still again.
        assert!(p[..61].iter().all(|&v| v == x0));
        assert!((p[120] - 0.6).abs() < 0.031 && p[120..161].iter().all(|&v| v == p[120]));
        assert!((p[270] - 0.35).abs() < 0.031);
        // The move is centered on the step and eases: slow at both ends.
        let mid = p.iter().position(|&v| v > 0.45).unwrap();
        assert!((t[mid] - 3.0).abs() < 0.1, "move centered at {}", t[mid]);
        let first = p.iter().position(|&v| v > x0 + 1e-9).unwrap();
        assert!(p[first + 1] - p[first] < (p[mid + 1] - p[mid]) / 4.0);
    }

    #[test]
    fn follow_solve_keeps_subject_in_frame_and_resets_at_cuts() {
        // 16:9 source to 9:16 (crop 0.316 wide). Subject sweeps 0.2 -> 0.8 over 4 s, then a cut
        // at 5 s to a shot with the subject at 0.25.
        let frames = track_frames(8.0, 5.0, |t| {
            let x = if t < 5.0 { 0.2 + 0.15 * t.min(4.0) } else { 0.25 };
            vec![person(x, 0.5, 0.08, 0.6)]
        });
        let mut a = analysis(1920, 1080, frames);
        a.cuts = vec![Time::from_secs(5.0)];
        let crop = fill_crop((1920, 1080), (1080, 1920));
        assert!((crop[0] - 0.31640625).abs() < 1e-9 && crop[1] == 1.0);
        let opts = ReframeOptions::default();
        let path = solve(&a, &opts, crop, (0.0, 8.0), 30.0);
        assert_eq!(path.shots.len(), 2);
        for f in &a.frames {
            let c = path.at(f.t.secs());
            let b = &f.boxes[0];
            let r = path.crop_at(f.t.secs());
            assert!(b.cx() > r[0] && b.cx() < r[0] + r[2], "subject out of frame at {}: {} vs {:?}", f.t, b.cx(), r);
            assert_eq!(c.cy, 0.5);
            assert!(r[0] >= -1e-9 && r[0] + r[2] <= 1.0 + 1e-9);
        }
        // Right after the cut the camera is already on the new spot (no pan across the cut).
        let after = path.at(5.0 + 1e-6).cx;
        assert!((after - 0.25).abs() < 0.04, "{after}");
        // Pan speed never beats the limit (plus easing slack).
        for s in &path.shots {
            for w in s.samples.windows(2) {
                let v = (w[1].cx - w[0].cx).abs() / (w[1].t - w[0].t);
                assert!(v <= opts.max_speed * crop[0] + 1e-6, "{v}");
            }
        }
    }

    #[test]
    fn cut_on_the_last_frame_starts_a_new_shot() {
        // A clip whose out point is one frame past a scene cut (a common trim): subject at 0.2
        // before the cut, 0.8 from the cut on. The clip's last frame (t = 3 s) is the cut.
        let frames = track_frames(4.0, 5.0, |t| vec![person(if t < 3.0 { 0.2 } else { 0.8 }, 0.5, 0.08, 0.6)]);
        let mut a = analysis(1920, 1080, frames);
        let rate = razor_core::Rate::FPS_30;
        a.cuts = vec![Time::from_frames(90, rate)];
        let times: Vec<f64> = (0..=90).map(|j| Time::from_frames(j, rate).secs()).collect();
        let crop = fill_crop((1920, 1080), (1080, 1920));
        let path = solve_at(&a, &ReframeOptions::default(), crop, &times);
        assert_eq!(path.shots.len(), 2, "the cut on the last frame was dropped");
        // The cut frame shows the new subject, and the shot before it never pans toward it.
        let r = path.crop_at(3.0);
        assert!(0.8 > r[0] && 0.8 < r[0] + r[2], "subject out of frame on the cut frame: {r:?}");
        let before = path.at(Time::from_frames(89, rate).secs()).cx;
        assert!((before - path.at(0.0).cx).abs() < 1e-9, "camera drifted toward the next shot: {before}");
    }

    #[test]
    fn vertical_source_to_square_frames_the_head() {
        // 9:16 source to 1:1: the crop is full width, 0.5625 tall, and moves vertically.
        let frames = track_frames(3.0, 5.0, |_| vec![person(0.5, 0.6, 0.3, 0.5)]);
        let a = analysis(1080, 1920, frames);
        let crop = fill_crop((1080, 1920), (1080, 1080));
        let path = solve(&a, &ReframeOptions::default(), crop, (0.0, 3.0), 30.0);
        let r = path.crop_at(1.5);
        assert!((r[2] - 1.0).abs() < 1e-9);
        let head = a.frames[0].boxes[0].head.unwrap()[1];
        let pos = (head - r[1]) / r[3];
        assert!((pos - crate::subject::HEAD_LINE).abs() < 0.12, "head sits {pos} down the crop");
    }

    #[test]
    fn zoom_tightens_on_a_small_subject() {
        let frames = track_frames(4.0, 5.0, |_| vec![person(0.5, 0.5, 0.05, 0.3)]);
        let a = analysis(1920, 1080, frames);
        let crop = fill_crop((1920, 1080), (1080, 1920));
        let opts = ReframeOptions { zoom: Some(crate::Zoom { fill: 0.6, max: 1.5 }), ..Default::default() };
        let path = solve(&a, &opts, crop, (0.0, 4.0), 30.0);
        let z = path.at(2.0).zoom;
        assert!(z > 1.3 && z <= 1.5 + 1e-9, "zoom {z}");
    }
}
