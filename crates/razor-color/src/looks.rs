//! Built-in creative looks, generated procedurally and baked to 33-point 3D LUTs on first use.
//! Each look is a function on display (Rec.709 gamma) RGB in 0..1. `look_cube` exports one as a
//! .cube so it can be shared or tweaked elsewhere.

use crate::cube::CubeLut;
use crate::math::*;

/// Names match `razor.color.creative`'s `look` choices (minus "none").
pub const LOOK_NAMES: &[&str] = &["teal_orange", "faded_film", "warm", "cool", "mono_contrast", "bleach_bypass"];

pub const LOOK_LUT_SIZE: usize = 33;

/// Index into `LOOK_NAMES`, or None for "none" and unknown names.
pub fn look_index(name: &str) -> Option<usize> {
    LOOK_NAMES.iter().position(|n| *n == name)
}

/// Smooth S-curve around `pivot` with slope `k` at the pivot, fixed at 0 and 1.
fn s_curve(x: f32, pivot: f32, k: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    // Two power segments that meet at the pivot with matching slope.
    if x < pivot {
        let t = x / pivot;
        pivot * t.powf(k)
    } else {
        let t = (1.0 - x) / (1.0 - pivot);
        1.0 - (1.0 - pivot) * t.powf(k)
    }
}

fn lab_of(c: [f32; 3]) -> [f32; 3] {
    oklab(srgb_to_linear3(c))
}

fn from_lab(l: [f32; 3]) -> [f32; 3] {
    linear_to_srgb3(oklab_inv(l)).map(|v| v.clamp(0.0, 1.0))
}

fn polar(l: [f32; 3]) -> (f32, f32, f32) {
    (l[0], (l[1] * l[1] + l[2] * l[2]).sqrt(), l[2].atan2(l[1]))
}

fn cart(lum: f32, c: f32, h: f32) -> [f32; 3] {
    [lum, c * h.cos(), c * h.sin()]
}

fn teal_orange(c: [f32; 3]) -> [f32; 3] {
    let (l, ch, h) = polar(lab_of(c));
    // Skin and orange sit near 55 deg in Oklab, teal near 235 deg. sin(2x) pulls every hue
    // toward whichever of the two is closer, smoothly.
    let orange = 55f32.to_radians();
    let h2 = h - 0.32 * (2.0 * (h - orange)).sin();
    let warmness = (h2 - orange).cos().max(0.0);
    let ch2 = ch * (1.0 + 0.18 * warmness);
    let mut lab = cart(l, ch2, h2);
    // Teal in the shadows, a touch of warmth in the highlights.
    let sh = (1.0 - smoothstep(0.15, 0.65, l)) * 0.035;
    let hi = smoothstep(0.55, 0.95, l) * 0.015;
    lab[1] += -sh * 0.75 + hi * 0.6;
    lab[2] += -sh * 0.35 + hi * 0.9;
    let out = from_lab(lab);
    out.map(|v| s_curve(v, 0.45, 1.18))
}

fn faded_film(c: [f32; 3]) -> [f32; 3] {
    let lab = lab_of(c);
    let (l, ch, h) = polar(lab);
    let mut lab = cart(l, ch * 0.72, h);
    // Green-cyan shadows, creamy highlights.
    let sh = 1.0 - smoothstep(0.1, 0.6, l);
    let hi = smoothstep(0.5, 1.0, l);
    lab[1] += -0.012 * sh + 0.004 * hi;
    lab[2] += 0.004 * sh + 0.018 * hi;
    let out = from_lab(lab);
    out.map(|v| 0.07 + 0.86 * s_curve(v, 0.5, 1.12))
}

fn white_gains(m: &[[f32; 3]; 3], c: [f32; 3]) -> [f32; 3] {
    linear_to_srgb3(apply_m3(m, srgb_to_linear3(c)))
}

fn warm(c: [f32; 3]) -> [f32; 3] {
    let m = white_balance(28.0, 4.0);
    let w = white_gains(&m, c);
    let (l, ch, h) = polar(lab_of(w.map(|v| v.clamp(0.0, 1.2))));
    let warmness = (h - 60f32.to_radians()).cos().max(0.0);
    from_lab(cart(l, ch * (1.04 + 0.08 * warmness), h)).map(|v| s_curve(v, 0.5, 1.05))
}

fn cool(c: [f32; 3]) -> [f32; 3] {
    let m = white_balance(-30.0, -3.0);
    let w = white_gains(&m, c);
    let (l, ch, h) = polar(lab_of(w.map(|v| v.clamp(0.0, 1.2))));
    let warmness = (h - 60f32.to_radians()).cos().max(0.0);
    let mut lab = cart(l, ch * (0.97 - 0.12 * warmness), h);
    let sh = 1.0 - smoothstep(0.1, 0.55, l);
    lab[1] -= 0.012 * sh;
    lab[2] -= 0.01 * sh;
    from_lab(lab).map(|v| s_curve(v, 0.5, 1.06))
}

fn mono_contrast(c: [f32; 3]) -> [f32; 3] {
    // A light red filter: skin glows, skies darken.
    let lin = srgb_to_linear3(c);
    let y = dot3(lin, [0.34, 0.58, 0.08]);
    let d = linear_to_srgb(y.max(0.0));
    let v = s_curve(d, 0.45, 1.55);
    let v = ((v - 0.02) / 0.98).clamp(0.0, 1.0);
    [v; 3]
}

fn bleach_bypass(c: [f32; 3]) -> [f32; 3] {
    let lum = luma(c).clamp(0.0, 1.0);
    let overlay = |b: f32| if lum < 0.5 { 2.0 * lum * b } else { 1.0 - 2.0 * (1.0 - lum) * (1.0 - b) };
    let o = c.map(|v| overlay(v.clamp(0.0, 1.0)));
    let mixed = mix3(c, o, 0.8);
    let y = luma(mixed);
    let desat = mix3(mixed, [y; 3], 0.55);
    desat.map(|v| s_curve(v, 0.48, 1.2))
}

/// One look applied to one display color.
pub fn apply_look(index: usize, c: [f32; 3]) -> [f32; 3] {
    match LOOK_NAMES.get(index).copied() {
        Some("teal_orange") => teal_orange(c),
        Some("faded_film") => faded_film(c),
        Some("warm") => warm(c),
        Some("cool") => cool(c),
        Some("mono_contrast") => mono_contrast(c),
        Some("bleach_bypass") => bleach_bypass(c),
        _ => c,
    }
}

/// The look as a 3D LUT (LOOK_LUT_SIZE points per edge).
pub fn look_cube(name: &str) -> Option<CubeLut> {
    let i = look_index(name)?;
    let mut l = CubeLut::from_fn_3d(LOOK_LUT_SIZE, |c| apply_look(i, c));
    l.title = format!("Razor {name}");
    Some(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_stay_in_range_and_keep_order_of_grays() {
        for (i, name) in LOOK_NAMES.iter().enumerate() {
            let mut last = -1.0;
            for k in 0..=20 {
                let v = k as f32 / 20.0;
                let o = apply_look(i, [v, v, v]);
                for x in o {
                    assert!((0.0..=1.0).contains(&x), "{name} {v} -> {o:?}");
                }
                let y = luma(o);
                assert!(y >= last - 1e-4, "{name}: gray ramp must not reverse ({v})");
                last = y;
            }
        }
    }

    #[test]
    fn looks_do_what_they_say() {
        let skin = [0.85, 0.62, 0.5];
        let to = look_index("teal_orange").unwrap();
        let dark_gray = apply_look(to, [0.15, 0.15, 0.15]);
        assert!(dark_gray[2] > dark_gray[0], "teal shadows {dark_gray:?}");
        let s = apply_look(to, skin);
        assert!(s[0] > s[2], "skin stays warm {s:?}");
        let mono = apply_look(look_index("mono_contrast").unwrap(), [0.8, 0.2, 0.1]);
        assert!(mono[0] == mono[1] && mono[1] == mono[2]);
        let faded = apply_look(look_index("faded_film").unwrap(), [0.0, 0.0, 0.0]);
        assert!(faded.iter().all(|&v| v > 0.04), "faded film lifts black {faded:?}");
        let w = apply_look(look_index("warm").unwrap(), [0.5, 0.5, 0.5]);
        assert!(w[0] > w[2]);
        let c = apply_look(look_index("cool").unwrap(), [0.5, 0.5, 0.5]);
        assert!(c[2] > c[0]);
        let bb = apply_look(look_index("bleach_bypass").unwrap(), [0.8, 0.3, 0.2]);
        assert!(hsv_sat(bb) < hsv_sat([0.8, 0.3, 0.2]));
        assert!(look_cube("none").is_none());
        assert_eq!(look_cube("warm").unwrap().data_3d.len(), 33 * 33 * 33);
    }
}
