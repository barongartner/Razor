//! Turns a densely sampled curve into a few keyframes. Each stretch between two keys may use
//! any of the editor's easings, so a hold-pan-hold becomes two eased keys instead of one key a
//! frame. Keys land on sample points and hit them exactly; everything in between stays within
//! the tolerance.
//!
//! The curve is first cut where it comes to rest or turns around (where an editor would put
//! keys by hand). A whole move from one rest to the next is tried as a single eased stretch;
//! moves that don't fit get keys greedily.

use razor_core::Interp;

/// Easings tried for every stretch, simplest first.
pub const EASINGS: [Interp; 6] = [
    Interp::Linear,
    Interp::EaseInOut,
    Interp::EaseIn,
    Interp::EaseOut,
    Interp::Bezier { x1: 0.25, y1: 0.1, x2: 0.25, y2: 1.0 },
    Interp::Bezier { x1: 0.33, y1: 0.0, x2: 0.67, y2: 1.0 },
];

/// Extra easings for a whole move from one rest to the next: an ease-in and an ease-out of any
/// length (`q` is roughly the share of the move spent speeding up or slowing down).
fn move_easings() -> Vec<Interp> {
    const Q: [f64; 6] = [0.05, 0.15, 0.25, 0.35, 0.42, 0.5];
    let mut v = Vec::with_capacity(Q.len() * Q.len());
    for q1 in Q {
        for q2 in Q {
            v.push(Interp::Bezier { x1: q1, y1: 0.0, x2: 1.0 - q2, y2: 1.0 });
        }
    }
    v
}

fn fits_with<const N: usize>(t: &[f64], v: &[[f64; N]], a: usize, b: usize, tol: [f64; N], cands: &[Interp]) -> Option<Interp> {
    if b <= a + 1 {
        return Some(Interp::Linear);
    }
    let span = (t[b] - t[a]).max(1e-12);
    'cand: for &interp in cands {
        for i in a + 1..b {
            let e = interp.ease((t[i] - t[a]) / span);
            for d in 0..N {
                if (v[a][d] + (v[b][d] - v[a][d]) * e - v[i][d]).abs() > tol[d] {
                    continue 'cand;
                }
            }
        }
        return Some(interp);
    }
    None
}

fn fits<const N: usize>(t: &[f64], v: &[[f64; N]], a: usize, b: usize, tol: [f64; N]) -> Option<Interp> {
    fits_with(t, v, a, b, tol, &EASINGS)
}

/// Longest stretch from `a` (ending at or before `last`) that fits: gallop out until one
/// fails, then binary search back. Returns its length in samples and its easing.
fn longest<const N: usize>(t: &[f64], v: &[[f64; N]], a: usize, last: usize, tol: [f64; N]) -> (usize, Interp) {
    let max_len = last - a;
    let (mut good, mut best) = (1usize, Interp::Linear);
    let mut bad = max_len + 1;
    while good < max_len {
        let len = (good * 2).min(max_len);
        match fits(t, v, a, a + len, tol) {
            Some(i) => {
                good = len;
                best = i;
            }
            None => {
                bad = len;
                break;
            }
        }
    }
    while bad - good > 1 {
        let m = (good + bad) / 2;
        match fits(t, v, a, a + m, tol) {
            Some(i) => {
                good = m;
                best = i;
            }
            None => bad = m,
        }
    }
    (good, best)
}

/// How many samples a stretch may give back so the next one starts on a better corner.
const LOOKBACK: usize = 12;
/// A sample moving less than this share of the tolerance per step is at rest.
const REST: f64 = 0.02;

/// Where the curve comes to rest or turns around: the natural places for keys. Always holds
/// the first and last sample.
fn breakpoints<const N: usize>(v: &[[f64; N]], tol: [f64; N]) -> Vec<usize> {
    let n = v.len();
    let mut b = vec![0, n - 1];
    let step = |i: usize, d: usize| (v[i + 1][d] - v[i][d]) / tol[d].max(1e-12);
    let resting = |i: usize| (0..N).all(|d| step(i, d).abs() < REST);
    let mut i = 0;
    while i + 1 < n {
        if resting(i) {
            let r0 = i;
            while i + 1 < n && resting(i) {
                i += 1;
            }
            if i - r0 >= 2 {
                b.push(r0);
                b.push(i);
            }
        } else {
            i += 1;
        }
    }
    for d in 0..N {
        let mut last = 0.0f64;
        for i in 0..n - 1 {
            let s = step(i, d);
            if s.abs() < REST {
                continue;
            }
            if last != 0.0 && s.signum() != last.signum() {
                b.push(i);
            }
            last = s;
        }
    }
    b.sort_unstable();
    b.dedup();
    b
}

/// Keys for samples `a..last` (the key at `last` is the next range's, or the caller's).
fn fit_range<const N: usize>(t: &[f64], v: &[[f64; N]], a: usize, last: usize, tol: [f64; N], moves: &[Interp], keys: &mut Vec<(usize, Interp)>) {
    if let Some(i) = fits_with(t, v, a, last, tol, &EASINGS).or_else(|| fits_with(t, v, a, last, tol, moves)) {
        keys.push((a, i));
        return;
    }
    let mut a = a;
    while a < last {
        let (len, interp) = longest(t, v, a, last, tol);
        let mut end = (a + len, interp);
        if a + len < last {
            // The longest stretch tends to run a few samples past a corner (the tolerance lets
            // it), which leaves the next stretch an awkward start. Try ending a little earlier
            // and keep the end that lets the next stretch reach furthest.
            let mut reach = a + len + longest(t, v, a + len, last, tol).0;
            for k in 1..len.min(LOOKBACK) {
                let b = a + len - k;
                let Some(i) = fits(t, v, a, b, tol) else { continue };
                let r = b + longest(t, v, b, last, tol).0;
                if r > reach {
                    reach = r;
                    end = (b, i);
                }
            }
        }
        keys.push((a, end.1));
        a = end.0;
    }
}

/// Indices of the samples that become keys, each with the easing toward the next key. The
/// first and last samples are always keys. `tol[d]` is the allowed error on dimension d.
pub fn fit<const N: usize>(t: &[f64], v: &[[f64; N]], tol: [f64; N]) -> Vec<(usize, Interp)> {
    let n = t.len().min(v.len());
    match n {
        0 => return Vec::new(),
        1 => return vec![(0, Interp::Linear)],
        _ => {}
    }
    let moves = move_easings();
    let mut keys = Vec::new();
    for w in breakpoints(&v[..n], tol).windows(2) {
        fit_range(t, v, w[0], w[1], tol, &moves, &mut keys);
    }
    keys.push((n - 1, Interp::Linear));
    // Drop every key whose neighbours one eased stretch can join (two holds at one value, a
    // little creep before a move, an ease-in plus a pan).
    let all: Vec<Interp> = EASINGS.iter().chain(moves.iter()).copied().collect();
    let mut changed = true;
    while changed {
        changed = false;
        let mut k = 1;
        while k + 1 < keys.len() {
            match fits_with(t, v, keys[k - 1].0, keys[k + 1].0, tol, &all) {
                Some(i) => {
                    keys[k - 1].1 = i;
                    keys.remove(k);
                    changed = true;
                }
                None => k += 1,
            }
        }
    }
    keys
}

/// Largest error of `keys` against the samples (for reports and tests).
pub fn max_error<const N: usize>(t: &[f64], v: &[[f64; N]], keys: &[(usize, Interp)]) -> [f64; N] {
    let mut err = [0.0; N];
    for w in keys.windows(2) {
        let ((a, interp), (b, _)) = (w[0], w[1]);
        let span = (t[b] - t[a]).max(1e-12);
        for i in a..=b {
            let e = interp.ease((t[i] - t[a]) / span);
            for d in 0..N {
                err[d] = f64::max(err[d], (v[a][d] + (v[b][d] - v[a][d]) * e - v[i][d]).abs());
            }
        }
    }
    err
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_pan_hold_is_few_keys() {
        // 0.5 s hold, a 2 s ease-in-out move, 1 s hold, sampled at 30 Hz.
        let t: Vec<f64> = (0..=105).map(|i| i as f64 / 30.0).collect();
        let v: Vec<[f64; 1]> = t
            .iter()
            .map(|&s| {
                let k = ((s - 0.5) / 2.0).clamp(0.0, 1.0);
                [100.0 + 500.0 * Interp::EaseInOut.ease(k)]
            })
            .collect();
        let keys = fit(&t, &v, [0.5]);
        assert!(keys.len() <= 4, "{keys:?}");
        assert!(max_error(&t, &v, &keys)[0] <= 0.5);
    }

    #[test]
    fn smoothed_pan_takes_a_handful_of_keys() {
        // What the camera solver makes: hold, constant-speed pan, hold, Gaussian-smoothed corners.
        let t: Vec<f64> = (0..240).map(|i| i as f64 / 30.0).collect();
        let raw: Vec<f64> = t.iter().map(|&s| 200.0 + 150.0 * (s - 2.0).clamp(0.0, 3.0)).collect();
        let sm = crate::path::gaussian(&raw, 0.2 * 30.0);
        let v: Vec<[f64; 1]> = sm.iter().map(|&x| [x]).collect();
        // Hold, ease in, pan, ease out, hold: 6 keys for 240 frames.
        let keys = fit(&t, &v, [1.5]);
        assert!(keys.len() <= 6, "{keys:?}");
        assert!(max_error(&t, &v, &keys)[0] <= 1.5);
    }

    #[test]
    fn wiggly_curve_stays_within_tolerance() {
        let t: Vec<f64> = (0..600).map(|i| i as f64 / 30.0).collect();
        let v: Vec<[f64; 2]> = t.iter().map(|&s| [300.0 * (s * 0.7).sin() + 40.0 * (s * 2.3).cos(), 50.0 * (s * 0.4).sin()]).collect();
        let keys = fit(&t, &v, [1.0, 1.0]);
        let e = max_error(&t, &v, &keys);
        assert!(e[0] <= 1.0 && e[1] <= 1.0, "{e:?}");
        assert!(keys.len() < 200, "{} keys for 600 samples", keys.len());
        assert_eq!(keys[0].0, 0);
        assert_eq!(keys.last().unwrap().0, 599);
    }
}
