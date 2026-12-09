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
//! Rec.709 gamma 2.4 R'G'B'. `ffmpeg_filter` builds that chain with the matrix and range spelled
//! out (so untagged files get the same guesses as the editor), and `ffmpeg_tags` the matching
//! encoder tags; razor-media's `proxy_args` and razor-analysis' proxy jobs both use them.

use crate::colorspace::ColorSpace;
use crate::params::{ConversionParams, to_display};
use crate::ycbcr::YuvMatrix;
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

/// swscale's `in_color_matrix` name for a source matrix ("auto" where swscale has none).
fn sws_matrix(m: YuvMatrix) -> &'static str {
    match m {
        YuvMatrix::Bt709 => "bt709",
        YuvMatrix::Bt601 => "bt601",
        YuvMatrix::Bt2020 => "bt2020",
        YuvMatrix::Smpte240m => "smpte240m",
        YuvMatrix::Fcc => "fcc",
        YuvMatrix::YCgCo | YuvMatrix::Rgb => "auto",
    }
}

/// A file path as a filtergraph option value, escaped for both levels ffmpeg parses (the
/// option string, then the graph). Backslashes become slashes first (ffmpeg takes both on
/// Windows).
fn filter_path(path: &str) -> String {
    let mut opt = String::new();
    for c in path.replace('\\', "/").chars() {
        if matches!(c, '\\' | '\'' | ':') {
            opt.push('\\');
        }
        opt.push(c);
    }
    let mut graph = String::new();
    for c in opt.chars() {
        if matches!(c, '\\' | '\'' | '[' | ']' | ',' | ';') {
            graph.push('\\');
        }
        graph.push(c);
    }
    graph
}

/// ffmpeg video filters that bring decoded frames of `source` into Razor's Rec.709 through the
/// `cube` of its conversion saved at `lut_file`: Y'CbCr to 16-bit R'G'B' with the source's own
/// matrix and range (resizing to `size` on the way when given), `lut3d` with tetrahedral
/// interpolation, then to 8-bit 4:2:0 BT.709 limited range, tagged BT.709 (`setparams`), so the
/// result is plain SDR that needs no conversion when it's played.
pub fn ffmpeg_filter(source: &ColorSpace, size: Option<(u32, u32)>, lut_file: &str) -> String {
    let range = if source.full_range { "pc" } else { "tv" };
    let resize = size.map(|(w, h)| format!("{w}:{h}:flags=bicubic:")).unwrap_or_default();
    format!(
        "scale={resize}in_color_matrix={m}:in_range={range},format=gbrp16le,lut3d=file={f}:interp=tetrahedral,\
         scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,\
         setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709",
        m = sws_matrix(source.matrix),
        f = filter_path(lut_file),
    )
}

/// Encoder tags for output made with `ffmpeg_filter`: BT.709 primaries, transfer and matrix,
/// limited range.
pub const FFMPEG_TAGS: [&str; 8] = ["-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709", "-color_range", "tv"];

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

    #[test]
    fn ffmpeg_filter_spells_out_the_chain() {
        let f = ffmpeg_filter(&ColorSpace::BT2100_HLG, Some((960, 540)), r"C:\Razor\proxy.cube");
        assert_eq!(
            f,
            "scale=960:540:flags=bicubic:in_color_matrix=bt2020:in_range=tv,format=gbrp16le,\
             lut3d=file=C\\\\:/Razor/proxy.cube:interp=tetrahedral,scale=out_color_matrix=bt709:out_range=tv,\
             format=yuv420p,setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709"
        );
        let g = ffmpeg_filter(&ColorSpace { full_range: true, ..ColorSpace::BT2100_PQ }, None, "razor.cube");
        assert!(g.starts_with("scale=in_color_matrix=bt2020:in_range=pc,format=gbrp16le,lut3d=file=razor.cube:"));
        assert!(!f.contains("arib") && !f.contains("2084") && !f.contains("zscale"));
        assert_eq!(FFMPEG_TAGS.join(" "), "-color_primaries bt709 -color_trc bt709 -colorspace bt709 -color_range tv");
    }
}
