//! Gamut compression: squeeze colors from a wider gamut (BT.2020, P3) into Rec.709 without the
//! hard clip that turns saturated reds, greens and yellows into flat neon blobs, and without
//! changing their hue or brightness.
//!
//! Every color is a mix of its own luminance `Y` (a grey) and a chroma part `c - Y`. Its
//! saturation here is `max_k (Y - c_k) / Y`: 0 on grey, exactly 1 on the Rec.709 edge (some
//! channel at 0), above 1 outside it. Saturation below a threshold is left alone; above it,
//! it rolls off along the ACES Reference Gamut Compression curve (power 1.2) so that the
//! source gamut's own edge lands on the Rec.709 edge. The color then moves straight toward
//! its grey: luminance stays put, the channel order (hue) never flips, nothing goes negative.
//!
//! How far outside Rec.709 a source reaches depends on the hue (BT.2020 cyan-blue overshoots
//! to 2.2, its yellows only to 1.14), so the limit comes from a table over hue: the angle of
//! the deficit vector `(Y - c) / Y`, in `HUE_BINS` bins, each holding the largest saturation
//! the source gamut's edge reaches there (widened by one bin each way so the linear
//! interpolation between bins never undershoots).

use crate::primaries::{Mat3, Primaries, conversion_matrix, mul3};

/// Exponent of the roll-off (ACES RGC uses 1.2).
pub const POWER: f32 = 1.2;

/// Hue bins in the limit table (8 vec4s in the uniform block).
pub const HUE_BINS: usize = 32;

/// Per-channel deficits `(Y - c_k) / Y`. The largest is the saturation.
fn deficits(c: [f32; 3], luma: [f32; 3]) -> Option<[f32; 3]> {
    let y = luma[0] * c[0] + luma[1] * c[1] + luma[2] * c[2];
    if y <= 0.0 { None } else { Some(c.map(|v| (y - v) / y)) }
}

/// Position of a deficit vector in the hue table, 0..HUE_BINS (wraps). The shader computes the
/// same thing with the same constants.
pub fn hue_position(d: [f32; 3]) -> f32 {
    let x = d[0] - 0.5 * d[1] - 0.5 * d[2];
    let y = 0.866_025_4 * (d[1] - d[2]);
    let a = y.atan2(x); // -pi..pi
    (a / std::f32::consts::TAU + 0.5) * HUE_BINS as f32
}

/// Largest saturation the source gamut reaches in each hue bin once converted to `dst` (1.0
/// where it stays inside). Computed once per pair and cached (it walks the gamut edge).
pub fn hue_limits(src: Primaries, dst: Primaries) -> [f32; HUE_BINS] {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    type Cache = Mutex<HashMap<(Primaries, Primaries), [f32; HUE_BINS]>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(l) = cache.lock().unwrap().get(&(src, dst)) {
        return *l;
    }
    let l = compute_hue_limits(src, dst);
    cache.lock().unwrap().insert((src, dst), l);
    l
}

fn compute_hue_limits(src: Primaries, dst: Primaries) -> [f32; HUE_BINS] {
    let m = conversion_matrix(src, dst);
    let luma = dst.luma();
    let mut bins = [1.0f32; HUE_BINS];
    // Saturation is scale invariant and grows from grey toward the gamut edge, so the maxima
    // sit on the edge: mixtures of two primaries.
    const N: usize = 8192;
    for edge in 0..3 {
        for i in 0..=N {
            let t = i as f32 / N as f32;
            let mut c = [0.0f32; 3];
            c[edge] = 1.0 - t;
            c[(edge + 1) % 3] = t;
            if let Some(d) = deficits(mul3(&m, c), luma) {
                let b = (hue_position(d).floor() as isize).rem_euclid(HUE_BINS as isize) as usize;
                bins[b] = bins[b].max(d[0].max(d[1]).max(d[2]));
            }
        }
    }
    // Widen by a bin each way (interpolation between bin centers stays at or above every edge
    // color it covers) and leave a hair of margin.
    let mut out = [1.0f32; HUE_BINS];
    for i in 0..HUE_BINS {
        let l = bins[(i + HUE_BINS - 1) % HUE_BINS].max(bins[i]).max(bins[(i + 1) % HUE_BINS]);
        out[i] = if l <= 1.0 + 1e-4 { 1.0 } else { l * 1.0005 };
    }
    out
}

/// The table's limit at a color's hue (linear between bin centers).
pub fn limit_at(table: &[f32; HUE_BINS], d: [f32; 3]) -> f32 {
    let t = hue_position(d) - 0.5;
    let f = t - t.floor();
    let i0 = (t.floor() as isize).rem_euclid(HUE_BINS as isize) as usize;
    let i1 = (i0 + 1) % HUE_BINS;
    table[i0] + (table[i1] - table[i0]) * f
}

/// The ACES RGC roll-off: `d` below `thr` unchanged, `lim` lands on 1.0.
#[inline]
pub fn rolloff(d: f32, thr: f32, lim: f32) -> f32 {
    if d <= thr || lim <= 1.0 {
        return d;
    }
    let scale = (lim - thr) / (((1.0 - thr) / (lim - thr)).powf(-POWER) - 1.0).powf(1.0 / POWER);
    let nd = (d - thr) / scale;
    thr + scale * nd / (1.0 + nd.powf(POWER)).powf(1.0 / POWER)
}

/// Compress one linear color (target primaries). `table` from `hue_limits`, `thr` 0..1.
pub fn compress(c: [f32; 3], luma: [f32; 3], table: &[f32; HUE_BINS], thr: f32) -> [f32; 3] {
    let Some(d) = deficits(c, luma) else { return c };
    let sat = d[0].max(d[1]).max(d[2]);
    if sat <= thr {
        return c;
    }
    let lim = limit_at(table, d);
    if lim <= 1.0 {
        return c;
    }
    let k = rolloff(sat, thr, lim) / sat;
    let y = luma[0] * c[0] + luma[1] * c[1] + luma[2] * c[2];
    c.map(|v| y + (v - y) * k)
}

/// Gamut conversion plus compression, ready to use.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct GamutMap {
    pub matrix: Mat3,
    pub luma: [f32; 3],
    pub table: [f32; HUE_BINS],
    pub threshold: f32,
}

impl GamutMap {
    pub fn new(src: Primaries, dst: Primaries, threshold: f32) -> GamutMap {
        GamutMap { matrix: conversion_matrix(src, dst), luma: dst.luma(), table: hue_limits(src, dst), threshold: threshold.clamp(0.0, 0.99) }
    }
    pub fn apply(&self, c: [f32; 3]) -> [f32; 3] {
        compress(mul3(&self.matrix, c), self.luma, &self.table, self.threshold)
    }
    pub fn compresses(&self) -> bool {
        self.table.iter().any(|l| *l > 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const L709: [f32; 3] = [0.2126, 0.7152, 0.0722];

    fn y(c: [f32; 3]) -> f32 {
        L709[0] * c[0] + L709[1] * c[1] + L709[2] * c[2]
    }

    #[test]
    fn bt2020_limits_by_hue() {
        let t = hue_limits(Primaries::Bt2020, Primaries::Bt709);
        let (lo, hi) = (t.iter().cloned().fold(9.0, f32::min), t.iter().cloned().fold(0.0, f32::max));
        // BT.2020 cyan-blue overshoots Rec.709 the most (about 2.2), yellows the least (1.1).
        assert!(lo > 1.05 && lo < 1.2 && hi > 2.1 && hi < 2.4, "{t:?}");
        let p3 = hue_limits(Primaries::DisplayP3, Primaries::Bt709);
        assert!(p3.iter().zip(t.iter()).all(|(a, b)| a <= b), "{p3:?} vs {t:?}");
        assert_eq!(hue_limits(Primaries::Bt709, Primaries::Bt709), [1.0; HUE_BINS]);
    }

    #[test]
    fn bt2020_lands_inside_rec709_keeping_hue_and_luminance() {
        let g = GamutMap::new(Primaries::Bt2020, Primaries::Bt709, 0.8);
        let n = 512;
        let mut last: Option<([f32; 3], [f32; 3])> = None;
        let mut worst_step = 0.0f32;
        for edge in 0..3 {
            for i in 0..=n {
                let t = i as f32 / n as f32;
                let mut c = [0.0f32; 3];
                c[edge] = 1.0 - t;
                c[(edge + 1) % 3] = t;
                let lin = mul3(&g.matrix, c);
                let o = g.apply(c);
                // Inside, luminance unchanged.
                assert!(o.iter().all(|v| *v >= -1e-4), "{c:?} -> {o:?}");
                assert!((y(o) - y(lin)).abs() < 1e-4, "{c:?}");
                // Channel order (hue) never flips.
                for a in 0..3 {
                    for b in 0..3 {
                        if lin[a] > lin[b] + 1e-4 {
                            assert!(o[a] >= o[b] - 1e-5, "{c:?}: {lin:?} -> {o:?}");
                        }
                    }
                }
                // Smooth along the edge: between neighbouring hues the output (scaled to max 1)
                // never moves more than the input does, plus a little.
                let mx = |v: [f32; 3]| v[0].max(v[1]).max(v[2]);
                let on = o.map(|v| v / mx(o));
                let ln = lin.map(|v| v / mx(lin));
                if let Some((po, pl)) = last {
                    if i > 0 {
                        let so = (0..3).map(|k| (on[k] - po[k]).abs()).fold(0.0, f32::max);
                        let sl = (0..3).map(|k| (ln[k] - pl[k]).abs()).fold(0.0, f32::max);
                        worst_step = worst_step.max(so - sl);
                    }
                }
                last = Some((on, ln));
            }
        }
        assert!(worst_step < 0.02, "output steps beyond the input along the edge: {worst_step}");
        // The primaries stay strongly saturated.
        for c in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
            let o = g.apply(c);
            let d = deficits(o, L709).unwrap();
            assert!(d.iter().cloned().fold(0.0, f32::max) > 0.9, "{c:?} {o:?}");
        }
    }

    #[test]
    fn in_gamut_colors_stay_put() {
        let g = GamutMap::new(Primaries::Bt2020, Primaries::Bt709, 0.8);
        let to2020 = conversion_matrix(Primaries::Bt709, Primaries::Bt2020);
        for c in [[0.62, 0.42, 0.33], [0.18, 0.18, 0.18], [0.9, 0.85, 0.2], [0.1, 0.3, 0.6]] {
            let o = g.apply(mul3(&to2020, c));
            for k in 0..3 {
                assert!((o[k] - c[k]).abs() < 2e-4, "{c:?} -> {o:?}");
            }
        }
    }

    #[test]
    fn rec709_source_never_compresses() {
        let g = GamutMap::new(Primaries::Bt709, Primaries::Bt709, 0.8);
        assert!(!g.compresses());
        let o = g.apply([0.3, 0.2, 0.1]);
        assert!((o[0] - 0.3).abs() < 1e-6 && (o[1] - 0.2).abs() < 1e-6 && (o[2] - 0.1).abs() < 1e-6);
        assert!(GamutMap::new(Primaries::DisplayP3, Primaries::Bt709, 0.8).compresses());
    }

    #[test]
    fn rolloff_is_continuous_and_monotonic() {
        let (thr, lim) = (0.8, 1.6);
        let mut last = 0.0;
        for i in 0..=400 {
            let d = i as f32 / 200.0;
            let c = rolloff(d, thr, lim);
            assert!(c >= last - 1e-6, "{d}");
            last = c;
        }
        assert!((rolloff(lim, thr, lim) - 1.0).abs() < 1e-3);
        assert!((rolloff(0.8001, thr, lim) - 0.8001).abs() < 1e-3);
    }
}
