//! Auto Color and Match Color on synthetic frames: a rink-like scene (ice, boards, jerseys,
//! skin, shadows) lit by different lights and exposures, checked by the statistics of the
//! corrected picture.

use super::*;

/// Reflectances of a hockey-ish scene and how much of the frame each covers.
const SCENE: &[([f32; 3], usize)] = &[
    ([0.72, 0.72, 0.72], 30), // ice
    ([0.80, 0.80, 0.80], 8),  // boards
    ([0.30, 0.30, 0.30], 8),  // glass, gray
    ([0.12, 0.12, 0.12], 8),  // benches
    ([0.03, 0.03, 0.03], 8),  // black pants, shadows
    ([0.010, 0.010, 0.010], 3),
    ([0.45, 0.06, 0.05], 8), // red jerseys
    ([0.05, 0.10, 0.42], 8), // blue jerseys
    ([0.50, 0.33, 0.24], 6), // faces
    ([0.20, 0.35, 0.12], 5), // green ad
    ([0.55, 0.45, 0.10], 4), // yellow ad
    ([0.85, 0.85, 0.85], 4),    // white jerseys
];

/// A 3x3 grid of 40x40 cells per frame; `light(cell)` gives each cell its light (linear RGB),
/// `gain` exposure in linear, `haze` a display-value lift. Pixels vary a little in brightness
/// so quantiles are smooth.
fn scene_pool(frames: usize, light: impl Fn(usize) -> [f32; 3], gain: f32, haze: f32) -> Pool {
    let total: usize = SCENE.iter().map(|s| s.1).sum();
    let mut px = Vec::new();
    let mut cells = Vec::new();
    for f in 0..frames {
        for cell in 0..9 {
            let l = light(cell);
            for i in 0..1600usize {
                // Pick a material by its share, varying with the cell and frame.
                let mut k = (i * 7919 + cell * 131 + f * 17) % total;
                let mut m = SCENE[0].0;
                for (refl, share) in SCENE {
                    if k < *share {
                        m = *refl;
                        break;
                    }
                    k -= share;
                }
                let shade = 0.5 + 0.55 * ((i * 37 % 101) as f32 / 100.0);
                let lin = [0, 1, 2].map(|c| m[c] * l[c] * gain * shade);
                let d = linear_to_srgb3(lin).map(|v| (haze + v * (1.0 - haze)).clamp(0.0, 1.0));
                px.push(d);
                cells.push((f * 9 + cell) as u16);
            }
        }
    }
    Pool { px, cell: cells, frames }
}

fn lit(light: [f32; 3], gain: f32) -> Pool {
    scene_pool(3, |_| light, gain, 0.0)
}

const NEUTRAL: [f32; 3] = [1.0, 1.0, 1.0];

fn show(name: &str, r: &AutoResult) {
    eprintln!(
        "{name}: params {:?}\n  before black {:.3} median {:.3} white {:.3} clip {:.4} cast {:.4} skin {:?}\n  after  black {:.3} median {:.3} white {:.3} clip {:.4} cast {:.4} skin {:?} wb {:.2} {:?}",
        r.params, r.before.black, r.before.median, r.before.white, r.before.clipped, r.before.neutral_chroma, r.before.skin_p95, r.after.black, r.after.median, r.after.white, r.after.clipped, r.after.neutral_chroma, r.after.skin_p95, r.wb_strength, r.notes
    );
}

#[test]
fn basic_model_identity_and_registry_params() {
    let m = BasicModel::new(&BasicParams::default());
    for c in [[0.1, 0.5, 0.9], [0.0, 0.0, 0.0], [1.0, 1.0, 1.0]] {
        assert_eq!(m.apply(c), c);
    }
    let d = razor_core::registry::get(BASIC).unwrap();
    let vals = BasicParams::default().values();
    assert_eq!(vals.len(), d.params.len());
    for (n, v) in vals {
        assert_eq!(d.param_desc(n).unwrap().default, v, "{n}");
    }
    // +1 stop doubles linear light at mid gray.
    let p = BasicParams { exposure: 1.0, ..Default::default() };
    let g = BasicModel::new(&p).apply([0.46; 3]);
    assert!((srgb_to_linear(g[1]) / srgb_to_linear(0.46) - 2.0).abs() < 0.01, "{g:?}");
}

#[test]
fn white_balance_solve_neutralizes_a_light() {
    for light in [[1.25, 1.0, 0.7], [0.85, 1.0, 1.2], [1.0, 1.1, 1.0], [1.05, 0.92, 1.05]] {
        let ([t, n], left) = white_balance_for(light);
        let out = apply_m3(&white_balance(t as f64, n as f64), light);
        let ab = chroma_ab(out);
        assert!(left < 0.004 && ab[0].hypot(ab[1]) < 0.004, "{light:?}: {t} {n} left {left}");
    }
}

#[test]
fn neutral_scene_is_left_nearly_alone() {
    let r = auto_color(&lit(NEUTRAL, 1.0)).unwrap();
    show("neutral", &r);
    let p = r.params;
    assert!(p.temperature.abs() <= 4.0 && p.tint.abs() <= 4.0, "{p:?}");
    assert!(p.exposure.abs() <= 0.35, "{p:?}");
    assert!(r.after.neutral_chroma < 0.01);
}

#[test]
fn cool_led_cast_goes_neutral() {
    let r = auto_color(&lit([0.82, 1.0, 1.22], 1.0)).unwrap();
    show("led", &r);
    assert!(r.before.neutral_chroma > 0.02, "{:?}", r.before);
    assert!(r.after.neutral_chroma < 0.012, "{:?}", r.after);
    assert!(r.params.temperature > 10.0, "a blue cast is warmed: {:?}", r.params);
}

#[test]
fn tungsten_cast_goes_neutral() {
    let r = auto_color(&lit([1.3, 1.0, 0.62], 1.0)).unwrap();
    show("tungsten", &r);
    assert!(r.before.neutral_chroma > 0.035);
    assert!(r.after.neutral_chroma < 0.015, "{:?}", r.after);
    assert!(r.params.temperature < -20.0);
}

#[test]
fn green_fluorescent_cast_takes_magenta_tint() {
    let r = auto_color(&lit([0.9, 1.08, 0.88], 1.0)).unwrap();
    show("green", &r);
    assert!(r.params.tint > 5.0, "{:?}", r.params);
    assert!(r.after.neutral_chroma < 0.012, "{:?}", r.after);
}

#[test]
fn underexposed_is_brought_up_to_full_range() {
    let r = auto_color(&lit(NEUTRAL, 0.22)).unwrap();
    show("under", &r);
    assert!(r.before.white < 0.7);
    assert!(r.params.exposure > 0.8, "{:?}", r.params);
    assert!((0.9..=0.985).contains(&r.after.white), "white near 100 IRE: {:?}", r.after);
    assert!(r.after.black <= 0.04, "{:?}", r.after);
    assert!(r.after.median > r.before.median + 0.15);
    assert!(r.after.clipped <= r.before.clipped + 0.004);
}

#[test]
fn overexposed_comes_down_and_spares_faces() {
    let r = auto_color(&lit(NEUTRAL, 2.6)).unwrap();
    show("over", &r);
    assert!(r.params.exposure < 0.0, "{:?}", r.params);
    assert!(r.after.median < r.before.median);
    assert!(r.after.clipped <= r.before.clipped + 0.003, "no more clipping: {:?}", r.after);
    let skin = r.after.skin_p95.expect("faces in the scene");
    assert!(skin <= 0.9, "faces below clipping: {skin}");
}

#[test]
fn milky_blacks_are_set_down() {
    let r = auto_color(&scene_pool(2, |_| NEUTRAL, 0.9, 0.09)).unwrap();
    show("haze", &r);
    assert!(r.before.black > 0.1);
    assert!(r.after.black < 0.035, "{:?}", r.after);
    assert!(r.after.white > 0.9);
}

#[test]
fn mixed_light_is_corrected_halfway_not_to_one_source() {
    // Left column under warm sodium-ish light, the rest under cool LEDs.
    let warm = [1.45, 1.0, 0.45];
    let cool = [0.85, 1.0, 1.15];
    let pool = scene_pool(2, |cell| if cell % 3 == 0 { warm } else { cool }, 1.0, 0.0);
    let r = auto_color(&pool).unwrap();
    show("mixed", &r);
    assert!(r.wb_strength < 1.0, "{r:?}");
    assert!(r.notes.iter().any(|n| n.contains("mixed")), "{:?}", r.notes);
    // Balanced between the sources: the worse side gets clearly better, and the better side
    // isn't pushed further off than the worse side ends up.
    let side = |p: &Pool, warm_side: bool| Look::of(&Pool::from_pixels(p.px.iter().zip(&p.cell).filter(|(_, c)| ((**c % 9) % 3 == 0) == warm_side).map(|(x, _)| *x).collect())).neutral_chroma;
    let graded = pool.graded(|c| BasicModel::new(&r.params).apply(c));
    let (bw, bc) = (side(&pool, true), side(&pool, false));
    let (aw, ac) = (side(&graded, true), side(&graded, false));
    eprintln!("mixed sides: warm {bw:.4} -> {aw:.4}, cool {bc:.4} -> {ac:.4}");
    assert!(bw.max(bc) > 0.04);
    assert!(aw.max(ac) < 0.85 * bw.max(bc), "worse side improves");
    assert!(ac <= aw + 0.01, "the cool side isn't pushed past the warm one");
}

#[test]
fn sodium_light_is_warm_but_not_boosted() {
    let r = auto_color(&lit([1.7, 1.0, 0.22], 0.8)).unwrap();
    show("sodium", &r);
    assert!(r.params.temperature <= -80.0, "{:?}", r.params);
    assert!(r.params.saturation <= 100.0, "{:?}", r.params);
    assert!(r.after.neutral_chroma < r.before.neutral_chroma * 0.75);
}

#[test]
fn night_stays_night() {
    // Mostly dark street, a few bright lamps and lit patches.
    let mut px = Vec::new();
    for i in 0..20000usize {
        let v = match i % 50 {
            0 => [1.0, 0.95, 0.85],
            1..=4 => [0.6, 0.55, 0.5],
            _ => {
                let s = 0.012 + 0.03 * ((i * 37 % 97) as f32 / 96.0);
                [s * 1.05, s, s * 0.95]
            }
        };
        px.push(linear_to_srgb3(v));
    }
    let r = auto_color(&Pool::from_pixels(px)).unwrap();
    show("night", &r);
    assert!(r.after.median < 0.3, "still dark: {:?}", r.after);
    assert!(r.params.exposure <= 1.5);
}

#[test]
fn a_big_red_object_does_not_tint_the_picture() {
    // A close-up full of red jersey, under neutral light, with some ice and boards.
    let mut px = Vec::new();
    for i in 0..20000usize {
        let shade = 0.6 + 0.8 * ((i * 31 % 89) as f32 / 88.0);
        let m = match i % 10 {
            0..=5 => [0.45, 0.06, 0.05],
            6 | 7 => [0.72, 0.72, 0.72],
            8 => [0.03, 0.03, 0.03],
            _ => [0.5, 0.33, 0.24],
        };
        px.push(linear_to_srgb3(m.map(|v| v * shade)).map(|v| v.clamp(0.0, 1.0)));
    }
    let r = auto_color(&Pool::from_pixels(px)).unwrap();
    show("red", &r);
    assert!(r.params.temperature.abs() <= 6.0 && r.params.tint.abs() <= 6.0, "{:?}", r.params);
}

#[test]
fn match_brings_a_clip_onto_the_reference() {
    // Reference: the scene under clean light, bright. Source: cool and a stop and a half under.
    let reference = lit([1.05, 1.0, 0.95], 1.1);
    let source = lit([0.8, 1.0, 1.25], 0.35);
    let r = match_color(&source, &reference).unwrap();
    eprintln!("match: {:?} residual {} notes {:?}\n  before {:?}\n  after {:?}\n  ref {:?}", r.params, r.residual.is_some(), r.notes, r.before, r.after, r.reference);
    let (a, f) = (r.after, r.reference);
    assert!((a.lab_mean[0] - f.lab_mean[0]).abs() < 0.02, "L");
    assert!((a.lab_mean[1] - f.lab_mean[1]).abs() < 0.006, "a");
    assert!((a.lab_mean[2] - f.lab_mean[2]).abs() < 0.006, "b");
    assert!((a.median - f.median).abs() < 0.04, "median {} vs {}", a.median, f.median);
    assert!((a.white - f.white).abs() < 0.05, "white {} vs {}", a.white, f.white);
    assert!((a.lab_std[0] / f.lab_std[0] - 1.0).abs() < 0.12, "L spread");
    assert!(r.params.exposure > 0.8 && r.params.temperature > 10.0, "{:?}", r.params);
    // Before it was clearly off.
    assert!((r.before.lab_mean[0] - f.lab_mean[0]).abs() > 0.1);
}

#[test]
fn match_to_itself_changes_nothing_much() {
    let a = lit([1.1, 1.0, 0.9], 0.9);
    let r = match_color(&a, &a).unwrap();
    assert!(r.residual.is_none());
    let p = r.params;
    assert!(p.temperature.abs() <= 3.0 && p.tint.abs() <= 3.0 && p.exposure.abs() <= 0.1 && (p.saturation - 100.0).abs() <= 4.0, "{p:?}");
}

#[test]
fn sample_times_cover_the_clip_and_the_playhead() {
    use razor_core::*;
    let secs = Time::from_secs;
    let m = MediaId(7);
    let item = Item {
        id: ItemId(1),
        name: "clip".into(),
        start: secs(5.0),
        duration: secs(10.0),
        kind: ItemKind::Media { media: m, source_in: secs(2.0), speed: Default::default(), stream: Stream::Video },
        effects: vec![],
        enabled: true,
        link: None,
        group: None,
        label: Default::default(),
        markers: vec![],
    };
    let t = sample_times(&item, None, 5);
    assert_eq!(t.len(), 5);
    assert_eq!(t[0].1, secs(3.0));
    assert_eq!(t[4].1, secs(11.0));
    let t = sample_times(&item, Some(secs(4.2) - secs(2.0) + secs(0.0)), 5);
    assert!(t.iter().any(|(l, s)| *l == secs(2.2) && *s == secs(4.2)), "{t:?}");
    assert_eq!(item_media(&item), Some(m));
}
