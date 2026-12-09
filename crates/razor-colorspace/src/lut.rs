//! The conversion baked into a .cube 3D LUT, so ffmpeg jobs (proxies on the helper, quick
//! previews) tone map exactly like the editor does:
//!
//! ```text
//! ffmpeg -i in.mov -vf "format=gbrp16le,lut3d=file=razor.cube:interp=tetrahedral,
//!   setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709,
//!   scale=out_color_matrix=bt709:out_range=tv,format=yuv420p" ...
//! ```
//!
//! swscale's Y'CbCr to RGB step uses the file's own matrix and range tags, so the LUT input is
//! the source's non-linear R'G'B' (what `razor_to_display` takes) and the output is Razor's
//! Rec.709 gamma 2.4 R'G'B'.

use crate::params::{ConversionParams, to_display};
use std::fmt::Write;

/// Lattice size for the LUTs Razor writes. 65 keeps tetrahedral interpolation within about
/// half a 10-bit code value of the shader on HLG.
pub const DEFAULT_SIZE: usize = 65;

/// A .cube file (Adobe/Resolve format, red fastest) of `to_display` over 0..1 R'G'B'.
pub fn cube(p: &ConversionParams, size: usize, title: &str) -> String {
    let n = size.max(2);
    let mut s = String::with_capacity(n * n * n * 28 + 128);
    let _ = writeln!(s, "TITLE \"{}\"", title.replace('"', "'"));
    let _ = writeln!(s, "LUT_3D_SIZE {n}");
    let _ = writeln!(s, "DOMAIN_MIN 0.0 0.0 0.0");
    let _ = writeln!(s, "DOMAIN_MAX 1.0 1.0 1.0");
    let step = 1.0 / (n - 1) as f32;
    for b in 0..n {
        for g in 0..n {
            for r in 0..n {
                let o = to_display([r as f32 * step, g as f32 * step, b as f32 * step], p);
                let _ = writeln!(s, "{:.6} {:.6} {:.6}", o[0], o[1], o[2]);
            }
        }
    }
    s
}

/// The lattice values of `cube` (red fastest), for callers that upload a 3D texture instead.
pub fn lattice(p: &ConversionParams, size: usize) -> Vec<[f32; 3]> {
    let n = size.max(2);
    let step = 1.0 / (n - 1) as f32;
    let mut v = Vec::with_capacity(n * n * n);
    for b in 0..n {
        for g in 0..n {
            for r in 0..n {
                v.push(to_display([r as f32 * step, g as f32 * step, b as f32 * step], p));
            }
        }
    }
    v
}

/// Look up `c` in a `lattice` of size `n` with tetrahedral interpolation (what ffmpeg's
/// lut3d interp=tetrahedral and Resolve do).
pub fn sample(l: &[[f32; 3]], n: usize, c: [f32; 3]) -> [f32; 3] {
    let f = c.map(|v| v.clamp(0.0, 1.0) * (n - 1) as f32);
    let i0 = f.map(|v| (v.floor() as usize).min(n - 2));
    let t = [f[0] - i0[0] as f32, f[1] - i0[1] as f32, f[2] - i0[2] as f32];
    let at = |dr: usize, dg: usize, db: usize| l[(i0[2] + db) * n * n + (i0[1] + dg) * n + i0[0] + dr];
    let c000 = at(0, 0, 0);
    let c111 = at(1, 1, 1);
    let (a, b, w) = if t[0] > t[1] {
        if t[1] > t[2] {
            (at(1, 0, 0), at(1, 1, 0), [1.0 - t[0], t[0] - t[1], t[1] - t[2], t[2]])
        } else if t[0] > t[2] {
            (at(1, 0, 0), at(1, 0, 1), [1.0 - t[0], t[0] - t[2], t[2] - t[1], t[1]])
        } else {
            (at(0, 0, 1), at(1, 0, 1), [1.0 - t[2], t[2] - t[0], t[0] - t[1], t[1]])
        }
    } else if t[2] > t[1] {
        (at(0, 0, 1), at(0, 1, 1), [1.0 - t[2], t[2] - t[1], t[1] - t[0], t[0]])
    } else if t[2] > t[0] {
        (at(0, 1, 0), at(0, 1, 1), [1.0 - t[1], t[1] - t[2], t[2] - t[0], t[0]])
    } else {
        (at(0, 1, 0), at(1, 1, 0), [1.0 - t[1], t[1] - t[0], t[0] - t[2], t[2]])
    };
    [0, 1, 2].map(|k| w[0] * c000[k] + w[1] * a[k] + w[2] * b[k] + w[3] * c111[k])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ColorSpace, conversion_for};

    #[test]
    fn lut_matches_the_shader_math() {
        let p = conversion_for(&ColorSpace::BT2100_HLG, &ColorSpace::REC709);
        let n = DEFAULT_SIZE;
        let l = lattice(&p, n);
        let mut worst_lin = 0.0f32;
        let mut at_worst = ([0.0f32; 3], [0.0f32; 3], [0.0f32; 3]);
        let mut errs = Vec::new();
        let mut seed = 12345u32;
        let mut rnd = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        // Skip the deepest shadows (below 3% signal), where HLG's square-root toe is steepest
        // and any LUT is coarse; they're near black on screen either way.
        for _ in 0..20000 {
            let c = [rnd(), rnd(), rnd()].map(|v| 0.03 + 0.97 * v);
            let want = to_display(c, &p);
            let got = sample(&l, n, c);
            for k in 0..3 {
                errs.push((want[k] - got[k]).abs());
                // In light: the gamma 2.4 encode makes near-zero channels of bright saturated
                // colors steep, so a small light error there is a big code value error.
                let e = (want[k].max(0.0).powf(2.4) - got[k].max(0.0).powf(2.4)).abs();
                if e > worst_lin {
                    worst_lin = e;
                    at_worst = (c, want, got);
                }
            }
        }
        errs.sort_by(f32::total_cmp);
        let p99 = errs[errs.len() * 99 / 100];
        let p999 = errs[errs.len() * 999 / 1000];
        assert!(p99 < 2e-3 && p999 < 0.04, "p99 {p99} p99.9 {p999}");
        assert!(worst_lin < 0.02, "worst in light {worst_lin} at {at_worst:?}");
        let text = cube(&p, 5, "razor hlg");
        assert!(text.starts_with("TITLE \"razor hlg\"\nLUT_3D_SIZE 5\n"));
        assert_eq!(text.lines().count(), 4 + 125);
    }
}
