//! CPU color math. The WGSL in `shaders/common.wgsl` mirrors these functions; keeping a CPU copy
//! lets the looks be baked to LUTs, lets stats run without a GPU, and makes the math testable.
//!
//! Working spaces:
//! - Display: Rec.709 / sRGB gamma-encoded values, what frames hold (see razor-gpu).
//! - Linear: the sRGB EOTF decoded, Rec.709 primaries. Exposure, white balance, saturation.
//! - Log: the ACEScct curve applied to linear Rec.709. Contrast, tone zones, offset. Middle gray
//!   (0.18) sits at `PIVOT`, one stop is 1/17.52.
//! - Oklab: perceptual lightness and opponent color. Hue curves, qualifier grade, match color.

use razor_core::Curve;

pub const LUMA709: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// ACEScct of linear 0.18.
pub const PIVOT: f32 = 0.413_588_4;
/// ACEScct units per stop.
pub const STOP: f32 = 1.0 / 17.52;

pub fn srgb_to_linear(c: f32) -> f32 {
    let a = c.abs();
    let l = if a <= 0.04045 { a / 12.92 } else { ((a + 0.055) / 1.055).powf(2.4) };
    l.copysign(c)
}

pub fn linear_to_srgb(l: f32) -> f32 {
    let a = l.abs();
    let c = if a <= 0.003_130_8 { a * 12.92 } else { 1.055 * a.powf(1.0 / 2.4) - 0.055 };
    c.copysign(l)
}

pub fn srgb_to_linear3(c: [f32; 3]) -> [f32; 3] {
    c.map(srgb_to_linear)
}

pub fn linear_to_srgb3(c: [f32; 3]) -> [f32; 3] {
    c.map(linear_to_srgb)
}

const CCT_A: f32 = 10.540_237_7;
const CCT_B: f32 = 0.072_905_534;

pub fn lin_to_log(x: f32) -> f32 {
    if x <= 0.007_812_5 { CCT_A * x + CCT_B } else { (x.log2() + 9.72) / 17.52 }
}

pub fn log_to_lin(y: f32) -> f32 {
    if y <= 0.155_251_14 { (y - CCT_B) / CCT_A } else { (y * 17.52 - 9.72).exp2() }
}

pub fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn luma(c: [f32; 3]) -> f32 {
    dot3(c, LUMA709)
}

/// Linear Rec.709 to Oklab.
pub fn oklab(c: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = c;
    let l = 0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b;
    let m = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b;
    let s = 0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b;
    let (l, m, s) = (l.cbrt(), m.cbrt(), s.cbrt());
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// Oklab to linear Rec.709.
pub fn oklab_inv(c: [f32; 3]) -> [f32; 3] {
    let [ll, a, b] = c;
    let l = ll + 0.396_337_78 * a + 0.215_803_76 * b;
    let m = ll - 0.105_561_346 * a - 0.063_854_17 * b;
    let s = ll - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l, m, s) = (l * l * l, m * m * m, s * s * s);
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

/// HSV hue of an RGB triple in 0..1 (0 red, 1/6 yellow, 1/3 green, 1/2 cyan, 2/3 blue).
pub fn hue(c: [f32; 3]) -> f32 {
    let mx = c[0].max(c[1]).max(c[2]);
    let mn = c[0].min(c[1]).min(c[2]);
    let d = mx - mn;
    if d <= 1e-6 {
        return 0.0;
    }
    let h = if mx == c[0] {
        (c[1] - c[2]) / d
    } else if mx == c[1] {
        2.0 + (c[2] - c[0]) / d
    } else {
        4.0 + (c[0] - c[1]) / d
    };
    (h / 6.0 + 1.0).fract()
}

/// HSV saturation, 0 for gray and black.
pub fn hsv_sat(c: [f32; 3]) -> f32 {
    let mx = c[0].max(c[1]).max(c[2]);
    let mn = c[0].min(c[1]).min(c[2]);
    if mx <= 1e-6 { 0.0 } else { ((mx - mn) / mx).clamp(0.0, 1.0) }
}

pub fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn mix3(a: [f32; 3], b: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k, a[2] + (b[2] - a[2]) * k]
}

// ---- White balance -------------------------------------------------------------------------

type M3 = [[f64; 3]; 3];

const RGB_TO_XYZ: M3 = [
    [0.412_456_4, 0.357_576_1, 0.180_437_5],
    [0.212_672_9, 0.715_152_2, 0.072_175_0],
    [0.019_333_9, 0.119_192_0, 0.950_304_1],
];

const BRADFORD: M3 = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];

fn mul(a: &M3, b: &M3) -> M3 {
    let mut o = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            o[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    o
}

fn mulv(a: &M3, v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| a[i][0] * v[0] + a[i][1] * v[1] + a[i][2] * v[2])
}

fn inv(m: &M3) -> M3 {
    let [[a, b, c], [d, e, f], [g, h, i]] = *m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    let k = 1.0 / det;
    [
        [(e * i - f * h) * k, (c * h - b * i) * k, (b * f - c * e) * k],
        [(f * g - d * i) * k, (a * i - c * g) * k, (c * d - a * f) * k],
        [(d * h - e * g) * k, (b * g - a * h) * k, (a * e - b * d) * k],
    ]
}

/// CIE 1960 uv of the Planckian locus (Krystek 1985), good from 1000 K to 15000 K.
fn planck_uv(t: f64) -> [f64; 2] {
    let u = (0.860_117_757 + 1.541_182_54e-4 * t + 1.286_412_12e-7 * t * t) / (1.0 + 8.424_202_35e-4 * t + 7.081_451_63e-7 * t * t);
    let v = (0.317_398_726 + 4.228_062_45e-5 * t + 4.204_816_91e-8 * t * t) / (1.0 - 2.897_418_16e-5 * t + 1.614_560_53e-7 * t * t);
    [u, v]
}

/// White balance as a 3x3 matrix on linear Rec.709 (row major). `temperature` and `tint` are
/// the -100..100 sliders. Positive temperature warms, positive tint adds magenta. Built as a
/// Bradford chromatic adaptation from an assumed scene white to D65, so it behaves like a
/// camera's white balance rather than a channel gain.
pub fn white_balance(temperature: f64, tint: f64) -> [[f32; 3]; 3] {
    if temperature == 0.0 && tint == 0.0 {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    let d65_xyz = mulv(&RGB_TO_XYZ, [1.0, 1.0, 1.0]);
    let uv = |xyz: [f64; 3]| {
        let d = xyz[0] + 15.0 * xyz[1] + 3.0 * xyz[2];
        [4.0 * xyz[0] / d, 6.0 * xyz[1] / d]
    };
    let d65_uv = uv(d65_xyz);
    let base_t = 6504.0;
    // Positive temperature means the scene light was bluer than D65, so adapting it to D65
    // warms the picture.
    let mired = (1.0e6 / base_t - temperature).clamp(50.0, 600.0);
    let t = 1.0e6 / mired;
    let p = planck_uv(t);
    let p0 = planck_uv(base_t);
    let (p_a, p_b) = (planck_uv(t - 10.0), planck_uv(t + 10.0));
    let tan = [p_b[0] - p_a[0], p_b[1] - p_a[1]];
    let len = (tan[0] * tan[0] + tan[1] * tan[1]).sqrt().max(1e-12);
    // Normal pointing toward green (+v).
    let mut n = [-tan[1] / len, tan[0] / len];
    if n[1] < 0.0 {
        n = [-n[0], -n[1]];
    }
    let duv = tint * 0.000_25;
    let su = d65_uv[0] + (p[0] - p0[0]) + n[0] * duv;
    let sv = d65_uv[1] + (p[1] - p0[1]) + n[1] * duv;
    // uv to xy to XYZ with Y = 1.
    let den = 2.0 * su - 8.0 * sv + 4.0;
    let (x, y) = (3.0 * su / den, 2.0 * sv / den);
    let src_xyz = [x / y, 1.0, (1.0 - x - y) / y];
    let rs = mulv(&BRADFORD, src_xyz);
    let rd = mulv(&BRADFORD, d65_xyz);
    let diag = [[rd[0] / rs[0], 0.0, 0.0], [0.0, rd[1] / rs[1], 0.0], [0.0, 0.0, rd[2] / rs[2]]];
    let adapt = mul(&inv(&BRADFORD), &mul(&diag, &BRADFORD));
    let m = mul(&inv(&RGB_TO_XYZ), &mul(&adapt, &RGB_TO_XYZ));
    m.map(|r| r.map(|v| v as f32))
}

pub fn apply_m3(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

// ---- Wheels --------------------------------------------------------------------------------

/// RGB direction of a wheel puck, with zero Rec.709 luma and unit length at the rim. The angle
/// follows the vectorscope (Cb right, Cr up), so dragging toward a vectorscope target pushes the
/// trace toward it. Strength is clamped to the unit circle.
pub fn wheel_rgb(v: [f64; 2]) -> [f32; 3] {
    let (cb, cr) = (v[0], v[1]);
    let r = (cb * cb + cr * cr).sqrt();
    if r < 1e-9 {
        return [0.0; 3];
    }
    let k = r.min(1.0) / r;
    let (cb, cr) = (cb * k, cr * k);
    // Inverse Rec.709 Y'CbCr with Y' = 0.
    let rgb = [1.574_8 * cr, -0.187_324 * cb - 0.468_124 * cr, 1.855_6 * cb];
    let len = (rgb[0] * rgb[0] + rgb[1] * rgb[1] + rgb[2] * rgb[2]).sqrt();
    let s = r.min(1.0) / len.max(1e-9);
    rgb.map(|c| (c * s) as f32)
}

// ---- Curves --------------------------------------------------------------------------------

/// Evaluates a curve, wrapping around for periodic (hue) curves so x = 0 and x = 1 meet
/// smoothly. Non-periodic curves use `Curve::eval` unchanged.
pub fn eval_curve(c: &Curve, x: f64) -> f64 {
    if !c.periodic || c.points.len() < 2 {
        return c.eval(x);
    }
    let mut base: Vec<[f64; 2]> = c.points.iter().map(|p| [p[0].rem_euclid(1.0), p[1]]).collect();
    base.sort_by(|a, b| a[0].total_cmp(&b[0]));
    base.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-9);
    // A point at x = 1 wrapped onto 0 duplicates the one at 0; dedup kept the first.
    let mut ext = Vec::with_capacity(base.len() * 3);
    for off in [-1.0, 0.0, 1.0] {
        ext.extend(base.iter().map(|p| [p[0] + off, p[1]]));
    }
    Curve { points: ext, periodic: false }.eval(x.rem_euclid(1.0))
}

/// True when the curve is the identity line (nothing to do). The monotone cubic through points
/// that all sit on y = x is that line, so checking the points is enough (no allocation, so it is
/// fine to call every frame).
pub fn is_identity(c: &Curve) -> bool {
    let p = &c.points;
    if c.periodic || p.len() < 2 {
        return p.is_empty() && !c.periodic;
    }
    let (lo, hi) = p.iter().fold((f64::MAX, f64::MIN), |(lo, hi), q| (lo.min(q[0]), hi.max(q[0])));
    lo <= 1e-6 && hi >= 1.0 - 1e-6 && p.iter().all(|q| (q[1] - q[0]).abs() < 1e-6)
}

/// True when the curve is flat at `y` everywhere: every point has that y.
pub fn is_flat(c: &Curve, y: f64) -> bool {
    !c.points.is_empty() && c.points.iter().all(|q| (q[1] - y).abs() < 1e-6)
}

// ---- Half floats ---------------------------------------------------------------------------

/// f32 to IEEE half, round to nearest even. Overflow saturates to +-65504 rather than infinity.
pub fn f16_bits(v: f32) -> u16 {
    let x = v.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let exp = ((x >> 23) & 0xff) as i32;
    let man = x & 0x7f_ffff;
    if exp == 0xff {
        return sign | if man != 0 { 0x7e00 } else { 0x7bff };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7bff;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = man | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = 1u32 << (shift - 1);
        let rest = m & ((1 << shift) - 1);
        let mut h = m >> shift;
        if rest > half || (rest == half && (h & 1) == 1) {
            h += 1;
        }
        return sign | h as u16;
    }
    let mut h = ((e as u32) << 10) | (man >> 13);
    let rest = man & 0x1fff;
    if rest > 0x1000 || (rest == 0x1000 && (h & 1) == 1) {
        h += 1;
    }
    if h >= 0x7c00 {
        return sign | 0x7bff;
    }
    sign | h as u16
}

pub fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((h >> 10) & 0x1f) as i32;
    let man = (h & 0x3ff) as f32;
    let v = match exp {
        0 => man * 2f32.powi(-24),
        0x1f => {
            if man == 0.0 {
                f32::INFINITY
            } else {
                f32::NAN
            }
        }
        _ => (1.0 + man / 1024.0) * 2f32.powi(exp - 15),
    };
    sign * v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_round_trips() {
        for i in -20..=140 {
            let c = i as f32 / 100.0;
            assert!((linear_to_srgb(srgb_to_linear(c)) - c).abs() < 1e-5, "{c}");
            let l = srgb_to_linear(c.abs()).max(0.0);
            assert!((log_to_lin(lin_to_log(l)) - l).abs() < 1e-5, "{l}");
        }
        assert!((lin_to_log(0.18) - PIVOT).abs() < 1e-5);
        // The two halves of the log curve meet.
        assert!((lin_to_log(0.007_812_5) - (0.007_812_5f32.log2() + 9.72) / 17.52).abs() < 1e-4);
    }

    #[test]
    fn oklab_round_trips_and_white_is_neutral() {
        let w = oklab([1.0, 1.0, 1.0]);
        assert!((w[0] - 1.0).abs() < 1e-3 && w[1].abs() < 1e-3 && w[2].abs() < 1e-3, "{w:?}");
        for c in [[0.2, 0.5, 0.9], [1.0, 0.0, 0.0], [0.01, 0.02, 0.0], [0.5, 0.5, 0.5]] {
            let back = oklab_inv(oklab(c));
            for k in 0..3 {
                assert!((back[k] - c[k]).abs() < 1e-4, "{c:?} {back:?}");
            }
        }
    }

    #[test]
    fn white_balance_identity_and_direction() {
        let m = white_balance(0.0, 0.0);
        assert_eq!(m, [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
        // Tiny settings stay close to identity (no jump at 0).
        let m = white_balance(0.01, 0.0);
        for i in 0..3 {
            for j in 0..3 {
                let e = if i == j { 1.0 } else { 0.0 };
                assert!((m[i][j] - e).abs() < 1e-3, "{m:?}");
            }
        }
        let gray = [0.18, 0.18, 0.18];
        let warm = apply_m3(&white_balance(50.0, 0.0), gray);
        assert!(warm[0] > warm[1] && warm[1] > warm[2], "warm {warm:?}");
        let cool = apply_m3(&white_balance(-50.0, 0.0), gray);
        assert!(cool[2] > cool[1] && cool[1] > cool[0], "cool {cool:?}");
        let magenta = apply_m3(&white_balance(0.0, 50.0), gray);
        assert!(magenta[1] < magenta[0] && magenta[1] < magenta[2], "magenta {magenta:?}");
        let green = apply_m3(&white_balance(0.0, -50.0), gray);
        assert!(green[1] > green[0] && green[1] > green[2], "green {green:?}");
        // Luminance roughly kept.
        assert!((luma(warm) - 0.18).abs() < 0.02);
    }

    #[test]
    fn wheel_directions_follow_the_vectorscope() {
        assert_eq!(wheel_rgb([0.0, 0.0]), [0.0; 3]);
        // Red sits at about 103 degrees.
        let a = 103f64.to_radians();
        let red = wheel_rgb([a.cos(), a.sin()]);
        assert!(red[0] > 0.5 && red[1] < 0.0 && red[2] < 0.0, "{red:?}");
        // Blue at about 355 degrees, i.e. +x.
        let blue = wheel_rgb([1.0, 0.0]);
        assert!(blue[2] > 0.5 && blue[0].abs() < 0.05, "{blue:?}");
        for v in [[0.3, 0.4], [-1.0, 0.2], [2.0, 2.0]] {
            let d = wheel_rgb(v);
            assert!(luma(d).abs() < 1e-4, "zero luma {d:?}");
            let len = dot3(d, d).sqrt();
            let r = (v[0] * v[0] + v[1] * v[1]).sqrt().min(1.0) as f32;
            assert!((len - r).abs() < 1e-4);
        }
    }

    #[test]
    fn periodic_curves_wrap() {
        let flat = Curve::flat(0.5);
        assert!(is_flat(&flat, 0.5));
        let c = Curve { points: vec![[0.0, 0.5], [0.1, 0.9], [0.5, 0.5], [1.0, 0.5]], periodic: true };
        assert!((eval_curve(&c, 0.1) - 0.9).abs() < 1e-9);
        // Values on both sides of the seam agree.
        assert!((eval_curve(&c, 0.999_999) - eval_curve(&c, 0.0)).abs() < 1e-4);
        // A bump near 0.95 wraps into x = 0.02.
        let w = Curve { points: vec![[0.3, 0.5], [0.95, 1.0]], periodic: true };
        assert!(eval_curve(&w, 0.02) > 0.6, "{}", eval_curve(&w, 0.02));
        assert!((eval_curve(&w, 1.95) - 1.0).abs() < 1e-9);
        assert!(is_identity(&Curve::identity()));
        assert!(!is_identity(&c));
    }

    #[test]
    fn half_float_conversion() {
        for v in [0.0f32, 1.0, -1.0, 0.5, 0.1, 65504.0, 1e-5, 6.0e-8, 0.333, 2.5, -0.75] {
            let back = f16_to_f32(f16_bits(v));
            let tol = (v.abs() * 1e-3).max(6.0e-8);
            assert!((back - v).abs() <= tol, "{v} -> {back}");
        }
        assert_eq!(f16_bits(1.0), 0x3c00);
        assert_eq!(f16_bits(-2.0), 0xc000);
        assert_eq!(f16_bits(1e9), 0x7bff);
        // Every value 0..255/255 survives with far less than 1/255 error.
        for i in 0..=255 {
            let v = i as f32 / 255.0;
            assert!((f16_to_f32(f16_bits(v)) - v).abs() < 2.5e-4);
        }
    }

    #[test]
    fn hue_positions() {
        assert!((hue([1.0, 0.0, 0.0]) - 0.0).abs() < 1e-6);
        assert!((hue([1.0, 1.0, 0.0]) - 1.0 / 6.0).abs() < 1e-6);
        assert!((hue([0.0, 1.0, 0.0]) - 1.0 / 3.0).abs() < 1e-6);
        assert!((hue([0.0, 0.0, 1.0]) - 2.0 / 3.0).abs() < 1e-6);
        assert!((hue([1.0, 0.0, 1.0]) - 5.0 / 6.0).abs() < 1e-6);
    }
}
