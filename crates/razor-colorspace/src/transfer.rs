//! Transfer functions (the "gamma" part of a color space), all in f32.
//!
//! Naming follows the standards: an OETF turns scene light into a signal (camera side), an
//! EOTF turns a signal into display light (screen side), an OOTF goes scene to display light.
//! Signals are 0..1. Linear light is 0..1 relative to the display's white for SDR, and cd/m2
//! (nits) where a function says so.

/// What a file's transfer tag means for us.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Transfer {
    /// BT.709 / BT.601 / BT.2020 SDR video (ffmpeg: bt709, smpte170m, bt2020-10, bt2020-12,
    /// bt1361e, smpte240m, iec61966-2-4). Shown on a BT.1886 (gamma 2.4) display.
    Bt709,
    /// sRGB (iec61966-2-1): stills, screen captures, iPhone photos.
    Srgb,
    /// Pure power 2.2 (gamma22, BT.470 M).
    Gamma22,
    /// Pure power 2.8 (gamma28, BT.470 BG).
    Gamma28,
    Linear,
    /// SMPTE ST 2084 perceptual quantizer (smpte2084): HDR10, Dolby Vision 8.1.
    Pq,
    /// Hybrid log-gamma, ARIB STD-B67 / BT.2100 (arib-std-b67): iPhone HDR video.
    Hlg,
}

impl Transfer {
    /// From ffmpeg's `av_color_transfer_name`. None for empty, "unknown" and anything we can't
    /// handle (log100, smpte428): the caller guesses.
    pub fn from_ffmpeg(name: &str) -> Option<Transfer> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "bt709" | "smpte170m" | "bt601" | "bt2020-10" | "bt2020_10" | "bt2020-12" | "bt2020_12" | "bt1361e" | "bt1361" | "smpte240m"
            | "iec61966-2-4" | "iec61966_2_4" => Transfer::Bt709,
            "iec61966-2-1" | "iec61966_2_1" | "srgb" => Transfer::Srgb,
            "gamma22" | "bt470m" => Transfer::Gamma22,
            "gamma28" | "bt470bg" => Transfer::Gamma28,
            "linear" => Transfer::Linear,
            "smpte2084" | "pq" => Transfer::Pq,
            "arib-std-b67" | "arib_std_b67" | "hlg" => Transfer::Hlg,
            _ => return None,
        })
    }

    /// The ffmpeg name to write when encoding.
    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            Transfer::Bt709 => "bt709",
            Transfer::Srgb => "iec61966-2-1",
            Transfer::Gamma22 => "gamma22",
            Transfer::Gamma28 => "gamma28",
            Transfer::Linear => "linear",
            Transfer::Pq => "smpte2084",
            Transfer::Hlg => "arib-std-b67",
        }
    }

    pub fn is_hdr(self) -> bool {
        matches!(self, Transfer::Pq | Transfer::Hlg)
    }

    /// Display gamma for the pure-power SDR curves (BT.1886 for video).
    pub fn display_gamma(self) -> Option<f32> {
        match self {
            Transfer::Bt709 => Some(2.4),
            Transfer::Gamma22 => Some(2.2),
            Transfer::Gamma28 => Some(2.8),
            _ => None,
        }
    }
}

/// Power that keeps the sign, so super-blacks and super-whites from limited-range video survive
/// a decode and re-encode unchanged.
#[inline]
pub fn spow(x: f32, p: f32) -> f32 {
    x.signum() * x.abs().powf(p)
}

// ---------------------------------------------------------------------------------------------
// sRGB (IEC 61966-2-1)
// ---------------------------------------------------------------------------------------------

/// sRGB signal to linear (piecewise, the real curve, not 2.2). Negative values mirror.
pub fn srgb_eotf(v: f32) -> f32 {
    let a = v.abs();
    let l = if a <= 0.04045 { a / 12.92 } else { ((a + 0.055) / 1.055).powf(2.4) };
    l.copysign(v)
}

/// Linear to sRGB signal.
pub fn srgb_inv_eotf(l: f32) -> f32 {
    let a = l.abs();
    let v = if a <= 0.003_130_8 { a * 12.92 } else { 1.055 * a.powf(1.0 / 2.4) - 0.055 };
    v.copysign(l)
}

// ---------------------------------------------------------------------------------------------
// BT.709 (camera) and BT.1886 (display)
// ---------------------------------------------------------------------------------------------

/// BT.709 OETF: scene light 0..1 to signal. Cameras use it; displays don't invert it (they use
/// BT.1886), which is where the "system gamma" of SDR video comes from.
pub fn bt709_oetf(l: f32) -> f32 {
    if l < 0.018 { 4.5 * l } else { 1.099 * l.powf(0.45) - 0.099 }
}

/// Inverse of `bt709_oetf` (signal back to scene light).
pub fn bt709_inv_oetf(v: f32) -> f32 {
    if v < 0.081 { v / 4.5 } else { ((v + 0.099) / 1.099).powf(1.0 / 0.45) }
}

/// BT.1886 EOTF: signal to display light in nits for a display with white `lw` and black `lb`.
/// With `lb == 0` this is `lw * v^2.4`.
pub fn bt1886_eotf(v: f32, lw: f32, lb: f32) -> f32 {
    let g = 2.4;
    let wr = lw.powf(1.0 / g);
    let br = lb.powf(1.0 / g);
    let a = (wr - br).powf(g);
    let b = br / (wr - br);
    a * (v + b).max(0.0).powf(g)
}

/// Inverse of `bt1886_eotf`.
pub fn bt1886_inv_eotf(l: f32, lw: f32, lb: f32) -> f32 {
    let g = 2.4;
    let wr = lw.powf(1.0 / g);
    let br = lb.powf(1.0 / g);
    let a = (wr - br).powf(g);
    let b = br / (wr - br);
    (l.max(0.0) / a).powf(1.0 / g) - b
}

// ---------------------------------------------------------------------------------------------
// PQ (SMPTE ST 2084, BT.2100)
// ---------------------------------------------------------------------------------------------

const PQ_M1: f32 = 2610.0 / 16384.0;
const PQ_M2: f32 = 2523.0 / 4096.0 * 128.0;
const PQ_C1: f32 = 3424.0 / 4096.0;
const PQ_C2: f32 = 2413.0 / 4096.0 * 32.0;
const PQ_C3: f32 = 2392.0 / 4096.0 * 32.0;

/// PQ signal 0..1 to display light in nits (0..10000).
pub fn pq_eotf(e: f32) -> f32 {
    let p = e.clamp(0.0, 1.0).powf(1.0 / PQ_M2);
    ((p - PQ_C1).max(0.0) / (PQ_C2 - PQ_C3 * p)).powf(1.0 / PQ_M1) * 10000.0
}

/// Nits to PQ signal.
pub fn pq_inv_eotf(nits: f32) -> f32 {
    let y = (nits / 10000.0).clamp(0.0, 1.0).powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * y) / (1.0 + PQ_C3 * y)).powf(PQ_M2)
}

// ---------------------------------------------------------------------------------------------
// HLG (ARIB STD-B67, BT.2100)
// ---------------------------------------------------------------------------------------------

const HLG_A: f32 = 0.178_832_77;
const HLG_B: f32 = 0.284_668_92; // 1 - 4a
const HLG_C: f32 = 0.559_910_7; // 0.5 - a ln(4a)

/// HLG OETF: normalized scene light 0..1 to signal.
pub fn hlg_oetf(e: f32) -> f32 {
    let e = e.max(0.0);
    if e <= 1.0 / 12.0 { (3.0 * e).sqrt() } else { HLG_A * (12.0 * e - HLG_B).ln() + HLG_C }
}

/// HLG signal to normalized scene light 0..1.
pub fn hlg_inv_oetf(v: f32) -> f32 {
    let v = v.max(0.0);
    if v <= 0.5 { v * v / 3.0 } else { (((v - HLG_C) / HLG_A).exp() + HLG_B) / 12.0 }
}

/// HLG system gamma for a display with peak `lw` nits (BT.2100 note 5e: 1.2 at 1000 nits).
/// Inside 400..2000 nits this is the BT.2100 formula; outside it, BT.2390's extended model.
pub fn hlg_system_gamma(lw: f32) -> f32 {
    if (400.0..=2000.0).contains(&lw) { 1.2 + 0.42 * (lw / 1000.0).log10() } else { 1.2 * 1.111f32.powf((lw / 1000.0).log2()) }
}

/// HLG OOTF: scene light (0..1 per channel, BT.2020 or the source's primaries) to display
/// light in nits on a display with peak `lw`. `luma` are the source's luminance weights
/// (BT.2020: 0.2627, 0.6780, 0.0593). Black level lift is left out (a 0 nit black).
pub fn hlg_ootf(rgb: [f32; 3], lw: f32, gamma: f32, luma: [f32; 3]) -> [f32; 3] {
    let ys = (luma[0] * rgb[0] + luma[1] * rgb[1] + luma[2] * rgb[2]).max(0.0);
    let k = if ys > 0.0 { lw * ys.powf(gamma - 1.0) } else { 0.0 };
    rgb.map(|c| c * k)
}

/// Inverse HLG OOTF: display nits back to scene light 0..1.
pub fn hlg_inv_ootf(nits: [f32; 3], lw: f32, gamma: f32, luma: [f32; 3]) -> [f32; 3] {
    let yd = (luma[0] * nits[0] + luma[1] * nits[1] + luma[2] * nits[2]).max(0.0);
    if yd <= 0.0 {
        return [0.0; 3];
    }
    let ys = (yd / lw).powf(1.0 / gamma);
    let k = 1.0 / (lw * ys.powf(gamma - 1.0));
    nits.map(|c| c * k)
}

/// Full HLG EOTF: signal to display nits (inverse OETF then OOTF).
pub fn hlg_eotf(rgb: [f32; 3], lw: f32, luma: [f32; 3]) -> [f32; 3] {
    hlg_ootf(rgb.map(hlg_inv_oetf), lw, hlg_system_gamma(lw), luma)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BT2020_Y: [f32; 3] = [0.2627, 0.6780, 0.0593];

    fn close(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn srgb_reference_points() {
        // IEC 61966-2-1: the linear segment ends at 0.04045 / 0.0031308.
        assert!(close(srgb_eotf(0.04045), 0.04045 / 12.92, 1e-7));
        assert!(close(srgb_eotf(0.5), 0.214_041_14, 1e-6));
        assert!(close(srgb_eotf(1.0), 1.0, 1e-6));
        assert!(close(srgb_inv_eotf(0.18), 0.461_356_1, 1e-5));
        for i in -10..=120 {
            let v = i as f32 / 100.0;
            assert!(close(srgb_inv_eotf(srgb_eotf(v)), v, 2e-6), "{v}");
        }
    }

    #[test]
    fn bt709_and_bt1886() {
        // BT.709 OETF: 18% grey is a 0.409 signal; knee at 0.018 -> 0.081.
        assert!(close(bt709_oetf(0.18), 0.409_008_3, 1e-5));
        assert!(close(bt709_oetf(0.018), 0.081_248, 1e-5));
        assert!(close(bt709_oetf(1.0), 1.0, 1e-6));
        for i in 0..=100 {
            let l = i as f32 / 100.0;
            assert!(close(bt709_inv_oetf(bt709_oetf(l)), l, 2e-6));
        }
        // BT.1886 with a 100 nit white and 0.1 nit black.
        assert!(close(bt1886_eotf(0.0, 100.0, 0.1), 0.1, 1e-4));
        assert!(close(bt1886_eotf(1.0, 100.0, 0.1), 100.0, 1e-3));
        assert!(close(bt1886_eotf(0.5, 100.0, 0.0), 100.0 * 0.5f32.powf(2.4), 1e-3));
        assert!(close(bt1886_inv_eotf(bt1886_eotf(0.37, 100.0, 0.1), 100.0, 0.1), 0.37, 1e-5));
    }

    #[test]
    fn pq_reference_points() {
        // BT.2408 table 1: 100 nits = 51% PQ, HDR reference white 203 = 58%, 1000 = 75%.
        // Exact values computed in f64 from the ST 2084 constants.
        assert!(close(pq_inv_eotf(100.0), 0.508_078, 5e-5));
        assert!(close(pq_inv_eotf(203.0), 0.580_689, 5e-5));
        assert!(close(pq_inv_eotf(1000.0), 0.751_827, 5e-5));
        assert!(close(pq_inv_eotf(10000.0), 1.0, 1e-6));
        assert!(close(pq_eotf(1.0), 10000.0, 0.05));
        assert!(close(pq_eotf(0.0), 0.0, 1e-6));
        // 10-bit full-range code 520 is the textbook 100 nits.
        assert!(close(pq_eotf(520.0 / 1023.0), 100.23, 0.05));
        for n in [0.01, 0.1, 1.0, 26.0, 48.0, 203.0, 600.0, 1000.0, 4000.0] {
            assert!((pq_eotf(pq_inv_eotf(n)) / n - 1.0).abs() < 2e-4, "{n}");
        }
    }

    #[test]
    fn hlg_reference_points() {
        assert!(close(hlg_oetf(1.0 / 12.0), 0.5, 1e-6));
        assert!(close(hlg_oetf(1.0), 1.0, 1e-6));
        for i in 0..=100 {
            let v = i as f32 / 100.0;
            assert!(close(hlg_oetf(hlg_inv_oetf(v)), v, 2e-6), "{v}");
        }
        // BT.2100 note 5e system gamma.
        assert!(close(hlg_system_gamma(1000.0), 1.2, 1e-6));
        assert!(close(hlg_system_gamma(2000.0), 1.326_433, 1e-5));
        assert!(close(hlg_system_gamma(400.0), 1.032_865, 1e-5));
        // BT.2408 table 1, on a 1000 nit display: 75% HLG is the 203 nit reference white,
        // 38% is the 18% grey card at 26 nits, 100% is the 1000 nit peak.
        let grey = |v: f32| hlg_eotf([v; 3], 1000.0, BT2020_Y)[1];
        assert!(close(grey(0.75), 203.0, 0.5), "{}", grey(0.75));
        assert!(close(grey(0.38), 26.2, 0.3), "{}", grey(0.38));
        assert!(close(grey(1.0), 1000.0, 0.01));
        // OOTF and its inverse.
        let s = [0.3, 0.12, 0.05];
        let back = hlg_inv_ootf(hlg_ootf(s, 1000.0, 1.2, BT2020_Y), 1000.0, 1.2, BT2020_Y);
        for i in 0..3 {
            assert!(close(back[i], s[i], 1e-5));
        }
    }

    #[test]
    fn names() {
        assert_eq!(Transfer::from_ffmpeg("arib-std-b67"), Some(Transfer::Hlg));
        assert_eq!(Transfer::from_ffmpeg("smpte2084"), Some(Transfer::Pq));
        assert_eq!(Transfer::from_ffmpeg("bt2020-10"), Some(Transfer::Bt709));
        assert_eq!(Transfer::from_ffmpeg("iec61966-2-1"), Some(Transfer::Srgb));
        assert_eq!(Transfer::from_ffmpeg(""), None);
        assert_eq!(Transfer::from_ffmpeg("unknown"), None);
        for t in [Transfer::Bt709, Transfer::Srgb, Transfer::Gamma22, Transfer::Gamma28, Transfer::Linear, Transfer::Pq, Transfer::Hlg] {
            assert_eq!(Transfer::from_ffmpeg(t.ffmpeg_name()), Some(t));
        }
    }
}
