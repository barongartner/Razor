//! Tone curves: HDR luminance (relative to HDR reference white) down to SDR (1.0 = SDR white).
//! `params.rs` decides what they're applied to (a hue-preserving norm or per channel).

use crate::transfer::{pq_eotf, pq_inv_eotf};

/// BT.2390 EETF (ITU-R BT.2390, section 5.4) in the PQ domain, black level lift left out.
/// Precomputed from the source and target peaks in nits.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Bt2390 {
    /// PQ signal of the source peak.
    pub src_peak_pq: f32,
    /// Target peak as a fraction of the source peak, in PQ (`maxLum`).
    pub max_lum: f32,
    /// Knee start (`KS = 1.5 maxLum - 0.5`). Signals below it pass unchanged.
    pub ks: f32,
}

impl Bt2390 {
    pub fn new(src_peak_nits: f32, dst_peak_nits: f32) -> Bt2390 {
        let src_peak_pq = pq_inv_eotf(src_peak_nits.max(1e-3));
        let max_lum = pq_inv_eotf(dst_peak_nits) / src_peak_pq;
        Bt2390 { src_peak_pq, max_lum, ks: 1.5 * max_lum - 0.5 }
    }

    /// The spline on the normalized PQ signal `e` (0..1 of the source peak).
    pub fn eetf_normalized(&self, e: f32, ks: f32, max_lum: f32) -> f32 {
        let e = e.clamp(0.0, 1.0);
        if e < ks || ks >= 1.0 {
            return e;
        }
        let t = (e - ks) / (1.0 - ks);
        let t2 = t * t;
        let t3 = t2 * t;
        (2.0 * t3 - 3.0 * t2 + 1.0) * ks + (t3 - 2.0 * t2 + t) * (1.0 - ks) + (-2.0 * t3 + 3.0 * t2) * max_lum
    }

    /// Nits in, nits out.
    pub fn map_nits(&self, nits: f32) -> f32 {
        if self.ks >= 1.0 {
            return nits;
        }
        let e = pq_inv_eotf(nits) / self.src_peak_pq;
        pq_eotf(self.eetf_normalized(e, self.ks, self.max_lum) * self.src_peak_pq)
    }
}

/// John Hable's filmic curve (Uncharted 2), with his published constants.
pub fn hable_raw(x: f32) -> f32 {
    const A: f32 = 0.15; // shoulder strength
    const B: f32 = 0.50; // linear strength
    const C: f32 = 0.10; // linear angle
    const D: f32 = 0.20; // toe strength
    const E: f32 = 0.02; // toe numerator
    const F: f32 = 0.30; // toe denominator
    ((x * (A * x + C * B) + D * E) / (x * (A * x + B) + D * F)) - E / F
}

/// Hable normalized so `white` maps to 1.0. `x` and `white` already include his exposure bias.
pub fn hable(x: f32, white: f32) -> f32 {
    hable_raw(x.max(0.0)) / hable_raw(white)
}

/// Stephen Hill's fit of the ACES RRT + sRGB ODT, input side (sRGB to ACES AP1 with the RRT's
/// saturation tweak). Row-major.
pub const ACES_IN: [[f32; 3]; 3] = [[0.59719, 0.35458, 0.04823], [0.07600, 0.90834, 0.01566], [0.02840, 0.13383, 0.83777]];
/// ...and the output side (AP1 back to linear sRGB with the ODT's desaturation).
pub const ACES_OUT: [[f32; 3]; 3] = [[1.60475, -0.53108, -0.07367], [-0.10208, 1.10813, -0.00605], [-0.00327, -0.07276, 1.07602]];

/// The RRT + ODT curve of Hill's fit (per channel, in AP1).
pub fn aces_curve(v: f32) -> f32 {
    let a = v * (v + 0.024_578_6) - 0.000_090_537;
    let b = v * (0.983_729 * v + 0.432_951) + 0.238_081;
    a / b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bt2390_shape() {
        let t = Bt2390::new(1000.0, 100.0);
        // Peak maps to the target peak, the knee passes through, and the curve is monotonic
        // and continuous with slope 1 at the knee (Hermite spline from BT.2390).
        assert!((t.map_nits(1000.0) - 100.0).abs() < 0.1, "{}", t.map_nits(1000.0));
        let knee_nits = pq_eotf(t.ks * t.src_peak_pq);
        assert!((t.map_nits(knee_nits * 0.9) - knee_nits * 0.9).abs() < 1e-2);
        let mut last = 0.0;
        for i in 1..=1000 {
            let n = i as f32;
            let m = t.map_nits(n);
            assert!(m >= last - 1e-3 && m <= 100.0 + 0.05, "{n} {m}");
            last = m;
        }
        let e = t.ks;
        let d = (t.eetf_normalized(e + 1e-3, t.ks, t.max_lum) - t.eetf_normalized(e, t.ks, t.max_lum)) / 1e-3;
        assert!((d - 1.0).abs() < 0.01, "slope {d}");
        // BT.2390 numbers for 1000 to 100 nits: maxLum 0.6758, KS 0.5137.
        assert!((t.max_lum - 0.675_80).abs() < 1e-4 && (t.ks - 0.513_70).abs() < 1e-4, "{t:?}");
        // When the target is as bright as the source there's nothing to do.
        let same = Bt2390::new(500.0, 600.0);
        assert_eq!(same.map_nits(321.0), 321.0);
    }

    #[test]
    fn hable_and_aces() {
        assert!(hable_raw(0.0).abs() < 1e-6);
        assert!((hable(11.2, 11.2) - 1.0).abs() < 1e-6);
        assert!(hable(0.5, 11.2) < hable(1.0, 11.2));
        // Hill's fit: black stays black, the curve saturates just above 1.
        assert!(aces_curve(0.0).abs() < 1e-3);
        assert!(aces_curve(1000.0) > 1.0 && aces_curve(1000.0) < 1.02);
        // White in sRGB stays neutral through the two matrices (rows sum to about 1).
        for r in ACES_IN.iter().chain(ACES_OUT.iter()) {
            assert!((r.iter().sum::<f32>() - 1.0).abs() < 1e-3);
        }
    }
}
