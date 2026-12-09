//! The whole conversion on known inputs: identity for SDR, HLG and PQ landmarks, every tone
//! mapper's shape, gamut handling, options, the uniform layout.

use razor_colorspace::params::{curve, decode, flags};
use razor_colorspace::*;

fn hlg_params(t: ToneMapper) -> ConversionParams {
    conversion_with(&ColorSpace::BT2100_HLG, &ColorSpace::REC709, &ConversionOptions { tone_mapper: t, ..Default::default() })
}

const ALL: [ToneMapper; 5] = [ToneMapper::Razor, ToneMapper::Bt2390, ToneMapper::Hable, ToneMapper::Aces, ToneMapper::Clip];

#[test]
fn uniform_layout() {
    assert_eq!(std::mem::size_of::<ConversionParams>(), 288);
    let p = ConversionParams::identity();
    let base = &p as *const _ as usize;
    let off = |f: *const u8| f as usize - base;
    assert_eq!(off(p.mode.as_ptr() as *const u8), 48);
    assert_eq!(off(p.levels.as_ptr() as *const u8), 64);
    assert_eq!(off(p.src_luma.as_ptr() as *const u8), 80);
    assert_eq!(off(p.curve.as_ptr() as *const u8), 112);
    assert_eq!(off(p.gamut.as_ptr() as *const u8), 128);
    assert_eq!(off(p.hue_lim.as_ptr() as *const u8), 144);
    assert_eq!(off(p.extra.as_ptr() as *const u8), 272);
    assert_eq!(p.as_bytes().len(), 288);
}

#[test]
fn sdr_rec709_and_srgb_pass_through() {
    for cs in [ColorSpace::REC709, ColorSpace::SRGB, ColorSpace { primaries: Primaries::Bt601_525, ..ColorSpace::REC709 }] {
        let p = conversion_for(&cs, &ColorSpace::REC709);
        assert!(p.is_identity(), "{cs:?}");
        assert_eq!(to_display([0.3, -0.02, 1.04], &p), [0.3, -0.02, 1.04]);
    }
}

#[test]
fn display_p3_sdr_converts_only_what_needs_it() {
    let p3 = ColorSpace { primaries: Primaries::DisplayP3, ..ColorSpace::REC709 };
    let p = conversion_for(&p3, &ColorSpace::REC709);
    assert!(!p.is_identity());
    assert_eq!(p.mode[0], decode::POWER);
    // Neutrals are untouched, including super-whites and super-blacks.
    for v in [0.0, 0.18, 0.5, 1.0, 1.05, -0.03] {
        let o = to_display([v; 3], &p);
        assert!(o.iter().all(|c| (c - v).abs() < 1e-5), "{v} {o:?}");
    }
    // Pure P3 red becomes a slightly more saturated Rec.709 red, not a negative clip.
    let o = to_display([1.0, 0.0, 0.0], &p);
    assert!(o[0] > 0.99 && o[1] >= 0.0 && o[2] >= 0.0 && o[1] < 0.2, "{o:?}");
    // sRGB-curve P3 (iPhone photos) re-encodes with sRGB.
    let photo = ColorSpace { primaries: Primaries::DisplayP3, ..ColorSpace::SRGB };
    let q = conversion_for(&photo, &ColorSpace::REC709);
    assert_eq!(q.mode[2], params::encode::SRGB);
    let g = to_display([0.5; 3], &q);
    assert!(g.iter().all(|c| (c - 0.5).abs() < 1e-5));
}

#[test]
fn hlg_landmarks() {
    for t in ALL {
        let p = hlg_params(t);
        assert_eq!(p.mode[0], decode::HLG);
        assert!(p.mode[3] & flags::MATRIX != 0 && p.mode[3] & flags::GAMUT_COMPRESS != 0);
        let grey = |v: f32| to_display([v; 3], &p)[1];
        assert!(grey(0.0).abs() < 2e-3, "{t:?} black {}", grey(0.0));
        // The 1000 nit HLG peak lands on SDR white for every curve.
        assert!((grey(1.0) - 1.0).abs() < 2e-3, "{t:?} peak {}", grey(1.0));
        // Monotonic grey ramp, all in range.
        let mut last = -1.0;
        for i in 0..=200 {
            let v = grey(i as f32 / 200.0);
            assert!(v >= last - 1e-5 && (0.0..=1.0).contains(&v), "{t:?} {i} {v}");
            last = v;
        }
        // Neutral stays neutral.
        let w = to_display([0.6; 3], &p);
        assert!((w[0] - w[1]).abs() < 1e-4 && (w[2] - w[1]).abs() < 1e-4, "{t:?} {w:?}");
    }
    // Where the HLG reference white (75%) and the 18% grey card (38%) land, per curve. These
    // pin the look; change them only on purpose.
    let at = |t: ToneMapper, v: f32| to_display([v; 3], &hlg_params(t))[1];
    // Clip: reference white is SDR white, the grey card sits at its BT.2408 level.
    assert!((at(ToneMapper::Clip, 0.75) - 1.0).abs() < 2e-3);
    assert!((at(ToneMapper::Clip, 0.38) - (26.24f32 / 203.15).powf(1.0 / 2.4)).abs() < 2e-3);
    // BT.2390 puts diffuse white just under 90% and leaves the grey card alone (below the knee).
    let w = at(ToneMapper::Bt2390, 0.75);
    assert!((0.85..0.91).contains(&w), "bt2390 white {w}");
    assert!((at(ToneMapper::Bt2390, 0.38) - at(ToneMapper::Clip, 0.38)).abs() < 1e-3);
    // Razor matches BT.2390 on neutrals (the norm only matters for colors).
    assert!((at(ToneMapper::Razor, 0.75) - w).abs() < 1e-3);
}

#[test]
fn hlg_colors_keep_hue_and_never_go_negative() {
    for t in ALL {
        let p = hlg_params(t);
        let n = 12;
        for r in 0..=n {
            for g in 0..=n {
                for b in 0..=n {
                    let c = [r as f32 / n as f32, g as f32 / n as f32, b as f32 / n as f32];
                    let o = to_display(c, &p);
                    assert!(o.iter().all(|v| v.is_finite() && (-1e-5..=1.0 + 1e-5).contains(v)), "{t:?} {c:?} {o:?}");
                }
            }
        }
        // Saturated BT.2020 colors keep their hue: the largest channel stays the largest and
        // the other two keep their order (as the source has them in Rec.709 linear light).
        for c in [[0.75, 0.2, 0.15], [0.2, 0.7, 0.3], [0.3, 0.35, 0.8], [0.85, 0.72, 0.2]] {
            let o = to_display(c, &p);
            let lin = transfer::hlg_eotf(c, 1000.0, Primaries::Bt2020.luma());
            let l709 = primaries::mul3(&primaries::conversion_matrix(Primaries::Bt2020, Primaries::Bt709), lin);
            let order = |v: [f32; 3]| {
                let mut i = [0usize, 1, 2];
                i.sort_by(|a, b| v[*b].total_cmp(&v[*a]));
                i
            };
            if t == ToneMapper::Aces {
                // ACES' matrices nudge hues on purpose; only the dominant channel is pinned.
                assert_eq!(order(o)[0], order(l709)[0], "{t:?} {c:?} {o:?} vs {l709:?}");
            } else {
                assert_eq!(order(o), order(l709), "{t:?} {c:?} {o:?} vs {l709:?}");
            }
        }
    }
}

#[test]
fn skin_tone_through_razor_curve() {
    // A face lit around 100 nits in HLG (about 60% signal), typical of iPhone footage: Razor
    // leaves it nearly where a plain clip would put it (no roll-off on skin).
    let skin = [0.66, 0.56, 0.50];
    let clip = to_display(skin, &hlg_params(ToneMapper::Clip));
    let razor = to_display(skin, &hlg_params(ToneMapper::Razor));
    for k in 0..3 {
        assert!((clip[k] - razor[k]).abs() < 0.06, "{clip:?} vs {razor:?}");
    }
    assert!(razor[0] > razor[1] && razor[1] > razor[2]);
}

#[test]
fn pq_landmarks() {
    let p = conversion_for(&ColorSpace::BT2100_PQ, &ColorSpace::REC709);
    assert_eq!(p.mode[0], decode::PQ);
    assert_eq!(p.mode[1], curve::BT2390);
    let grey = |nits: f32| to_display([transfer::pq_inv_eotf(nits); 3], &p)[1];
    assert!((grey(1000.0) - 1.0).abs() < 2e-3);
    assert_eq!(grey(4000.0), grey(1000.0));
    // Same reference white handling as HLG: 203 nits lands just under 90%.
    assert!((0.85..0.91).contains(&grey(203.0)));
    // 26 nits (grey card) is untouched: 26/203 encoded with gamma 2.4.
    assert!((grey(26.0) - (26.0f32 / 203.0).powf(1.0 / 2.4)).abs() < 2e-3);
}

#[test]
fn exposure_and_reference_white() {
    let base = hlg_params(ToneMapper::Razor);
    let up = conversion_with(&ColorSpace::BT2100_HLG, &ColorSpace::REC709, &ConversionOptions { exposure: 1.0, ..Default::default() });
    let g = |p: &ConversionParams| to_display([0.38; 3], p)[1];
    assert!(g(&up) > g(&base) * 1.2, "{} {}", g(&up), g(&base));
    let dim_white = conversion_with(&ColorSpace::BT2100_HLG, &ColorSpace::REC709, &ConversionOptions { reference_white: 100.0, ..Default::default() });
    assert!(g(&dim_white) > g(&base));
}

#[test]
fn options_from_project_settings() {
    let seq = SequenceColor { tone_mapper: ToneMapper::Hable, hdr_exposure: 0.5, ..Default::default() };
    let o = ConversionOptions::new(&seq, &MediaColor::default());
    assert_eq!((o.tone_mapper, o.exposure), (ToneMapper::Hable, 0.5));
    assert_eq!(ConversionOptions::new(&seq, &MediaColor { hdr_mode: HdrMode::Clip }).tone_mapper, ToneMapper::Clip);
    assert_eq!(ConversionOptions::new(&seq, &MediaColor { hdr_mode: HdrMode::ToneMap }).tone_mapper, ToneMapper::Hable);
    let clip_seq = SequenceColor { tone_mapper: ToneMapper::Clip, ..Default::default() };
    assert_eq!(ConversionOptions::new(&clip_seq, &MediaColor { hdr_mode: HdrMode::ToneMap }).tone_mapper, ToneMapper::Razor);
    // SDR clips ignore all of it.
    assert!(conversion_for_clip(&ColorSpace::REC709, &seq, &MediaColor { hdr_mode: HdrMode::Clip }).is_identity());
}

#[test]
fn project_lookup() {
    use razor_core::*;
    let mut p = Project::new("hdr");
    let seq = p.add_sequence("Main", SequenceSettings::default());
    let path = r"F:\Space\Razor\TestMedia\hdr\iPhone HLG DV 8.4 1080p30.mov";
    let info = MediaInfo {
        kind: MediaKind::Video,
        duration: Time::from_secs(10.0),
        video: Some(VideoInfo {
            width: 1920,
            height: 1080,
            rate: Rate::FPS_30,
            codec: "hevc".into(),
            pix_fmt: "yuv420p10le".into(),
            bit_depth: 10,
            color_primaries: "bt2020".into(),
            color_transfer: "arib-std-b67".into(),
            color_matrix: "bt2020nc".into(),
            ..Default::default()
        }),
        audio: vec![],
        container: "mov".into(),
        creation_time: None,
        timecode: None,
        file_size: 0,
    };
    let m = p.import_media(path, info, None).unwrap();
    let a = conversion_for_media(&p, seq, m);
    assert_eq!((a.mode[0], a.mode[1]), (decode::HLG, curve::BT2390));
    p.set_media_hdr_mode(&[m], HdrMode::Clip).unwrap();
    assert_eq!(conversion_for_media(&p, seq, m).mode[1], curve::CLIP);
    assert!(conversion_for_media(&p, seq, MediaId(424242)).is_identity());
}
