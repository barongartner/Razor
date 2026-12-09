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
//! How far outside Rec.709 a source can reach depends on the hue (BT.2020 blue overshoots
//! far more than its red), so the limit is kept per hue side: which channel falls short
//! (R short = cyan side, G short = magenta side, B short = yellow side), blended smoothly
//! between sides.

use crate::primaries::{Mat3, Primaries, conversion_matrix, mul3};

/// Exponent of the roll-off (ACES RGC uses 1.2).
pub const POWER: f32 = 1.2;

/// Per-channel deficits `(Y - c_k) / Y`. The largest is the saturation.
fn deficits(c: [f32; 3], luma: [f32; 3]) -> Option<[f32; 3]> {
    let y = luma[0] * c[0] + luma[1] * c[1] + luma[2] * c[2];
    if y <= 0.0 { None } else { Some(c.map(|v| (y - v) / y)) }
}

/// Largest saturation that colors in `src`'s gamut reach once converted to `dst`, for each
/// hue side (the channel that falls short). 1.0 means that side never leaves the target.
pub fn limits(src: Primaries, dst: Primaries) -> [f32; 3] {
    let m = conversion_matrix(src, dst);
    let luma = dst.luma();
    let mut best = [1.0f32; 3];
    // Saturation is scale invariant and grows from grey toward the gamut edge, so the maxima
    // sit on the edge: mixtures of two primaries.
    const N: usize = 4096;
    for edge in 0..3 {
        for i in 0..=N {
            let t = i as f32 / N as f32;
            let mut c = [0.0f32; 3];
            c[edge] = 1.0 - t;
            c[(edge + 1) % 3] = t;
            if let Some(d) = deficits(mul3(&m, c), luma) {
                let k = (0..3).max_by(|a, b| d[*a].total_cmp(&d[*b])).unwrap();
                best[k] = best[k].max(d[k]);
            }
        }
    }
    best.map(|l| if l <= 1.0 + 1e-4 { 1.0 } else { l * 1.0005 })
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

/// Width (in deficit) over which a neighbouring hue side's limit fades in.
pub const SIDE_BLEND: f32 = 0.15;

/// 1 for the side with the largest deficit, fading to 0 for sides `SIDE_BLEND` behind it.
#[inline]
pub fn side_weight(sat: f32, d: f32) -> f32 {
    let t = (1.0 - (sat - d) / SIDE_BLEND).clamp(0.0, 1.0);
    t * t
}

/// Compress one linear color (target primaries). `lims` from `limits`, `thr` 0..1.
pub fn compress(c: [f32; 3], luma: [f32; 3], lims: [f32; 3], thr: f32) -> [f32; 3] {
    let Some(d) = deficits(c, luma) else { return c };
    let sat = d[0].max(d[1]).max(d[2]);
    if sat <= thr {
        return c;
    }
    // The limit of the side this color is on (its largest deficit). Near a tie between two
    // sides the other side's limit fades in, so the result stays continuous, and the limit is
    // never below the one of the color's own side (so source colors always land inside).
    let lim = (0..3).map(|k| lims[k] * side_weight(sat, d[k])).fold(0.0, f32::max);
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
    pub limits: [f32; 3],
    pub threshold: f32,
}

impl GamutMap {
    pub fn new(src: Primaries, dst: Primaries, threshold: f32) -> GamutMap {
        GamutMap { matrix: conversion_matrix(src, dst), luma: dst.luma(), limits: limits(src, dst), threshold: threshold.clamp(0.0, 0.99) }
    }
    pub fn apply(&self, c: [f32; 3]) -> [f32; 3] {
        compress(mul3(&self.matrix, c), self.luma, self.limits, self.threshold)
    }
    pub fn compresses(&self) -> bool {
        self.limits.iter().any(|l| *l > 1.0)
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
    fn bt2020_limits_per_side() {
        let l = limits(Primaries::Bt2020, Primaries::Bt709);
        // BT.2020 blue and cyan-green overshoot Rec.709 the most, red the least.
        assert!(l.iter().all(|v| *v > 1.1 && *v < 2.6), "{l:?}");
        let p3 = limits(Primaries::DisplayP3, Primaries::Bt709);
        assert!(p3.iter().zip(l.iter()).all(|(a, b)| a <= b), "{p3:?} vs {l:?}");
        assert_eq!(limits(Primaries::Bt709, Primaries::Bt709), [1.0; 3]);
    }

    #[test]
    fn bt2020_lands_inside_rec709_keeping_hue_and_luminance() {
        let g = GamutMap::new(Primaries::Bt2020, Primaries::Bt709, 0.8);
        let n = 64;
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
            }
        }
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
