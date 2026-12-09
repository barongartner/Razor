//! `ConversionParams`: the uniform block the WGSL snippet reads, how to build it for a clip, and
//! `to_display`, the CPU twin of the shader (same steps, same order, same constants).

use crate::colorspace::ColorSpace;
use crate::gamut;
use crate::primaries::{IDENTITY, Mat3, Primaries, conversion_matrix, mul3};
use crate::tonemap::{self, Bt2390};
use crate::transfer::{self, Transfer, pq_eotf, pq_inv_eotf, spow};
use bytemuck::{Pod, Zeroable};
use razor_core::{HdrMode, MediaColor, SequenceColor, ToneMapper};

pub mod decode {
    pub const IDENTITY: u32 = 0;
    pub const POWER: u32 = 1;
    pub const SRGB: u32 = 2;
    pub const LINEAR: u32 = 3;
    pub const HLG: u32 = 4;
    pub const PQ: u32 = 5;
}
pub mod curve {
    pub const NONE: u32 = 0;
    /// Per channel: min(c, 1).
    pub const CLIP: u32 = 1;
    /// BT.2390 EETF per channel in PQ (Razor's default).
    pub const BT2390: u32 = 2;
    /// Hable per channel.
    pub const HABLE: u32 = 3;
    /// ACES (Hill's fit) per channel in AP1.
    pub const ACES: u32 = 4;
    /// BT.2390 EETF on max(R,G,B) with the RGB ratios kept (exact hue).
    pub const BT2390_MAXRGB: u32 = 5;
}
pub mod encode {
    pub const POWER: u32 = 1;
    pub const SRGB: u32 = 2;
    pub const LINEAR: u32 = 3;
}
pub mod flags {
    /// Apply the gamut matrix (source to target primaries).
    pub const MATRIX: u32 = 1;
    pub const GAMUT_COMPRESS: u32 = 2;
    pub const CLAMP: u32 = 4;
}

/// The `RazorColor` uniform block: 18 vec4s, 288 bytes; std140 and std430 lay it out
/// identically. Upload with `params.as_bytes()`.
///
/// | offset | field    | WGSL        | meaning |
/// |---|---|---|---|
/// | 0   | m_r      | vec4<f32> | row 0 of the linear source-to-target gamut matrix (w unused) |
/// | 16  | m_g      | vec4<f32> | row 1 |
/// | 32  | m_b      | vec4<f32> | row 2 |
/// | 48  | mode     | vec4<u32> | x decode (`decode::*`), y curve (`curve::*`), z encode (`encode::*`), w flags (`flags::*`) |
/// | 64  | levels   | vec4<f32> | x decode power, y encode power, z scale after decode (HDR: exposure gain / reference white nits), w HLG peak nits |
/// | 80  | src_luma | vec4<f32> | xyz source luminance weights (HLG OOTF), w HLG system gamma |
/// | 96  | dst_luma | vec4<f32> | xyz target luminance weights, w unused |
/// | 112 | curve    | vec4<f32> | BT.2390: x PQ(source peak), y maxLum, z KS, w reference white nits. Hable: x bias, y 1/hable(bias peak). ACES: x gain, y 1/aces(gain peak) |
/// | 128 | gamut    | vec4<f32> | x compression threshold (saturation where it starts), yzw reserved |
/// | 144 | hue_lim  | array<vec4<f32>, 8> | the 32-bin gamut limit table by hue (`gamut::hue_limits`), 4 per vec4 |
/// | 272 | extra    | vec4<f32> | reserved, zero |
///
/// `mode.x == 0` means "leave the pixel alone": plain Rec.709 and every other SDR clip whose
/// gamut fits. The shader returns its input untouched, so those clips look exactly as before.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct ConversionParams {
    pub m_r: [f32; 4],
    pub m_g: [f32; 4],
    pub m_b: [f32; 4],
    pub mode: [u32; 4],
    pub levels: [f32; 4],
    pub src_luma: [f32; 4],
    pub dst_luma: [f32; 4],
    pub curve: [f32; 4],
    pub gamut: [f32; 4],
    pub hue_lim: [[f32; 4]; 8],
    pub extra: [f32; 4],
}

impl ConversionParams {
    /// Pass-through (what plain Rec.709 clips get).
    pub fn identity() -> ConversionParams {
        let mut p = ConversionParams::zeroed();
        p.set_matrix(IDENTITY);
        p.levels = [1.0, 1.0, 1.0, 1000.0];
        p.gamut = [0.8, 0.0, 0.0, 0.0];
        p.hue_lim = [[1.0; 4]; 8];
        p
    }
    /// True when the shader returns pixels unchanged (callers can skip the work).
    pub fn is_identity(&self) -> bool {
        self.mode[0] == decode::IDENTITY
    }
    pub fn as_bytes(&self) -> &[u8] {
        bytemuck::bytes_of(self)
    }
    fn set_matrix(&mut self, m: Mat3) {
        [self.m_r, self.m_g, self.m_b] = m.map(|r| [r[0], r[1], r[2], 0.0]);
    }
    fn matrix(&self) -> Mat3 {
        [self.m_r, self.m_g, self.m_b].map(|r| [r[0], r[1], r[2]])
    }
    /// The hue limit table as a flat array.
    pub fn hue_table(&self) -> [f32; gamut::HUE_BINS] {
        let mut t = [0.0; gamut::HUE_BINS];
        for (i, v) in t.iter_mut().enumerate() {
            *v = self.hue_lim[i / 4][i % 4];
        }
        t
    }
}

/// Everything besides the two color spaces that shapes the conversion.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ConversionOptions {
    pub tone_mapper: ToneMapper,
    /// HDR luminance (nits) that lands on SDR white before the roll-off (BT.2408: 203).
    pub reference_white: f32,
    /// Exposure trim for HDR sources, in stops.
    pub exposure: f32,
    /// Peak of the display HLG is rendered for (sets the HLG system gamma). iPhone HLG is
    /// mastered for 1000 nits (its Dolby Vision RPU says so: source_max_pq 3079 of 4095).
    pub hlg_peak: f32,
    /// Brightest PQ value to expect (mastering display max or MaxCLL when known).
    pub pq_peak: f32,
    /// Saturation (1 = Rec.709 edge) where gamut compression starts.
    pub gamut_threshold: f32,
}

impl Default for ConversionOptions {
    fn default() -> Self {
        ConversionOptions { tone_mapper: ToneMapper::Razor, reference_white: 203.0, exposure: 0.0, hlg_peak: 1000.0, pq_peak: 1000.0, gamut_threshold: 0.8 }
    }
}

impl ConversionOptions {
    /// From the sequence's settings and the clip's override.
    pub fn new(seq: &SequenceColor, media: &MediaColor) -> ConversionOptions {
        let tone_mapper = match media.hdr_mode {
            HdrMode::Auto => seq.tone_mapper,
            HdrMode::ToneMap if seq.tone_mapper == ToneMapper::Clip => ToneMapper::Razor,
            HdrMode::ToneMap => seq.tone_mapper,
            HdrMode::Clip => ToneMapper::Clip,
        };
        ConversionOptions { tone_mapper, reference_white: seq.hdr_reference_white, exposure: seq.hdr_exposure, ..Default::default() }
    }
}

/// Hable's own exposure bias from his post.
pub const HABLE_BIAS: f32 = 2.0;

/// Uniforms to bring `source` into `target` with default options (Razor's tone mapper, 203
/// nit reference white, no exposure trim).
pub fn conversion_for(source: &ColorSpace, target: &ColorSpace) -> ConversionParams {
    conversion_with(source, target, &ConversionOptions::default())
}

/// Uniforms to bring `source` into `target`. Targets are SDR: an HDR target is treated as
/// Rec.709 until Razor grows an HDR timeline.
pub fn conversion_with(source: &ColorSpace, target: &ColorSpace, o: &ConversionOptions) -> ConversionParams {
    let target = if target.is_hdr() { ColorSpace::REC709 } else { *target };
    let dst_prim = target.primaries;
    let needs_gamut = source.primaries != dst_prim && (source.primaries.is_wide() || dst_prim.is_wide());
    let mut p = ConversionParams::identity();
    if !source.is_hdr() && !needs_gamut {
        return p;
    }

    // Decode, and for SDR encode back to the same curve (so in-gamut colors don't move).
    let (dec, dec_pow) = match source.transfer {
        Transfer::Hlg => (decode::HLG, 1.0),
        Transfer::Pq => (decode::PQ, 1.0),
        Transfer::Srgb => (decode::SRGB, 1.0),
        Transfer::Linear => (decode::LINEAR, 1.0),
        t => (decode::POWER, t.display_gamma().unwrap_or(2.4)),
    };
    let enc_space = if source.is_hdr() { target.transfer } else { source.transfer };
    let (enc, enc_pow) = match enc_space {
        Transfer::Srgb => (encode::SRGB, 1.0),
        Transfer::Linear => (encode::LINEAR, 1.0),
        t => (encode::POWER, t.display_gamma().unwrap_or(2.4)),
    };

    let mut fl = 0;
    if source.primaries != dst_prim {
        fl |= flags::MATRIX;
        p.set_matrix(conversion_matrix(source.primaries, dst_prim));
    }
    let g = gamut::GamutMap::new(source.primaries, dst_prim, o.gamut_threshold);
    if g.compresses() {
        fl |= flags::GAMUT_COMPRESS;
    }
    p.gamut = [g.threshold, 0.0, 0.0, 0.0];
    for (i, v) in g.table.iter().enumerate() {
        p.hue_lim[i / 4][i % 4] = *v;
    }
    let src_luma = source.primaries.luma();
    let dst_luma = dst_prim.luma();
    p.src_luma = [src_luma[0], src_luma[1], src_luma[2], transfer::hlg_system_gamma(o.hlg_peak)];
    p.dst_luma = [dst_luma[0], dst_luma[1], dst_luma[2], 0.0];

    let mut crv = curve::NONE;
    if source.is_hdr() {
        fl |= flags::CLAMP;
        let gain = 2f32.powf(o.exposure);
        let peak_nits = if source.transfer == Transfer::Hlg { o.hlg_peak } else { o.pq_peak };
        let white = o.reference_white.max(1.0);
        let peak_rel = peak_nits * gain / white;
        p.levels[2] = gain / white;
        p.levels[3] = o.hlg_peak;
        // The EETF works in absolute nits: source peak after exposure, target peak = the
        // reference white (SDR 1.0).
        let eetf = Bt2390::new(peak_nits * gain, white);
        let bt2390 = [eetf.src_peak_pq, eetf.max_lum, eetf.ks, white];
        match o.tone_mapper {
            ToneMapper::Clip => crv = curve::CLIP,
            ToneMapper::Razor => {
                crv = curve::BT2390;
                p.curve = bt2390;
            }
            ToneMapper::Bt2390 => {
                crv = curve::BT2390_MAXRGB;
                p.curve = bt2390;
            }
            ToneMapper::Hable => {
                crv = curve::HABLE;
                p.curve = [HABLE_BIAS, 1.0 / tonemap::hable_raw(HABLE_BIAS * peak_rel.max(1.0)), 0.0, 0.0];
            }
            ToneMapper::Aces => {
                crv = curve::ACES;
                p.curve = [1.0, 1.0 / tonemap::aces_curve(peak_rel.max(1.0)), 0.0, 0.0];
            }
        }
    } else {
        p.levels[2] = 1.0;
    }
    p.mode = [dec, crv, enc, fl];
    p.levels[0] = dec_pow;
    p.levels[1] = enc_pow;
    p
}

/// The shader's `razor_to_display` on the CPU, step for step.
pub fn to_display(rgb: [f32; 3], p: &ConversionParams) -> [f32; 3] {
    let [dec, crv, enc, fl] = p.mode;
    if dec == decode::IDENTITY {
        return rgb;
    }
    let mut lin = match dec {
        decode::POWER => rgb.map(|c| spow(c, p.levels[0])),
        decode::SRGB => rgb.map(transfer::srgb_eotf),
        decode::HLG => {
            let e = rgb.map(|c| transfer::hlg_inv_oetf(c.clamp(0.0, 1.0)));
            let ys = (e[0] * p.src_luma[0] + e[1] * p.src_luma[1] + e[2] * p.src_luma[2]).max(0.0);
            let k = if ys > 0.0 { p.levels[3] * ys.powf(p.src_luma[3] - 1.0) } else { 0.0 };
            e.map(|c| c * k)
        }
        decode::PQ => rgb.map(|c| pq_eotf(c.clamp(0.0, 1.0))),
        _ => rgb,
    };
    lin = lin.map(|c| c * p.levels[2]);
    if fl & flags::MATRIX != 0 {
        lin = mul3(&p.matrix(), lin);
    }
    let luma = [p.dst_luma[0], p.dst_luma[1], p.dst_luma[2]];
    if fl & flags::GAMUT_COMPRESS != 0 {
        lin = gamut::compress(lin, luma, &p.hue_table(), p.gamut[0]);
    }
    if crv != curve::NONE {
        lin = apply_curve(lin, crv, p);
        lin = fit_to_white(lin, luma);
    }
    if fl & flags::CLAMP != 0 {
        lin = lin.map(|c| c.clamp(0.0, 1.0));
    }
    match enc {
        encode::SRGB => lin.map(transfer::srgb_inv_eotf),
        encode::LINEAR => lin,
        _ => lin.map(|c| spow(c, 1.0 / p.levels[1])),
    }
}

/// BT.2390 on one relative value (1.0 = reference white).
fn bt2390_rel(c: f32, p: &ConversionParams) -> f32 {
    let e = (pq_inv_eotf(c.max(0.0) * p.curve[3]) / p.curve[0]).min(1.0);
    let o = Bt2390 { src_peak_pq: p.curve[0], max_lum: p.curve[1], ks: p.curve[2] }.eetf_normalized(e, p.curve[2], p.curve[1]);
    pq_eotf(o * p.curve[0]) / p.curve[3]
}

fn apply_curve(lin: [f32; 3], crv: u32, p: &ConversionParams) -> [f32; 3] {
    match crv {
        curve::CLIP => lin.map(|c| c.min(1.0)),
        curve::BT2390 if p.curve[2] < 1.0 => lin.map(|c| bt2390_rel(c, p)),
        curve::BT2390_MAXRGB if p.curve[2] < 1.0 => {
            let n = lin[0].max(lin[1]).max(lin[2]);
            if n <= 0.0 {
                return lin;
            }
            let k = bt2390_rel(n, p) / n;
            lin.map(|c| c * k)
        }
        curve::HABLE => lin.map(|c| tonemap::hable_raw(c.max(0.0) * p.curve[0]) * p.curve[1]),
        curve::ACES => {
            let i = lin.map(|c| c.max(0.0) * p.curve[0]);
            let t = mul3(&tonemap::ACES_IN, i).map(|c| tonemap::aces_curve(c) * p.curve[1]);
            mul3(&tonemap::ACES_OUT, t)
        }
        _ => lin,
    }
}

/// Anything still above white slides toward its own luminance (keeps hue and brightness,
/// gives up saturation), so bright saturated lights don't clip into flat blobs.
fn fit_to_white(c: [f32; 3], luma: [f32; 3]) -> [f32; 3] {
    let mx = c[0].max(c[1]).max(c[2]);
    if mx <= 1.0 {
        return c;
    }
    let y = (luma[0] * c[0] + luma[1] * c[1] + luma[2] * c[2]).clamp(0.0, 1.0);
    let k = (1.0 - y) / (mx - y);
    c.map(|v| y + (v - y) * k)
}

/// `conversion_with` for a project clip: its tags, its override, its sequence's settings.
pub fn conversion_for_clip(source: &ColorSpace, seq: &SequenceColor, media: &MediaColor) -> ConversionParams {
    conversion_with(source, &ColorSpace::REC709, &ConversionOptions::new(seq, media))
}

/// Primaries the working space uses (for scopes and UI).
pub const WORKING_PRIMARIES: Primaries = Primaries::Bt709;
