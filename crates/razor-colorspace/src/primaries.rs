//! Color primaries (the gamut part of a color space), RGB to XYZ, and the 3x3 matrices that
//! move linear light between gamuts. Matrices are built in f64 from the published
//! chromaticities and handed out as f32.

/// Row-major 3x3: `out[i] = sum_j m[i][j] * in[j]`.
pub type Mat3 = [[f32; 3]; 3];

pub const IDENTITY: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Primaries {
    /// BT.709 / sRGB.
    Bt709,
    /// BT.2020 / BT.2100: iPhone HDR, HDR10.
    Bt2020,
    /// Display P3 (P3 primaries, D65 white; ffmpeg smpte432): iPhone photos and screen
    /// recordings, many iPhone SDR videos.
    DisplayP3,
    /// DCI-P3 (P3 primaries, DCI white; ffmpeg smpte431): cinema masters.
    DciP3,
    /// BT.601 625-line / PAL (ffmpeg bt470bg).
    Bt601_625,
    /// BT.601 525-line / NTSC (ffmpeg smpte170m, smpte240m).
    Bt601_525,
    /// BT.470 System M (ffmpeg bt470m), C white.
    Bt470M,
    /// EBU Tech 3213 (ffmpeg jedec-p22, ebu3213).
    Ebu3213,
}

/// xy chromaticities: red, green, blue, white.
pub struct Chromaticities {
    pub r: [f64; 2],
    pub g: [f64; 2],
    pub b: [f64; 2],
    pub w: [f64; 2],
}

const D65: [f64; 2] = [0.3127, 0.3290];

impl Primaries {
    /// From ffmpeg's `av_color_primaries_name`. None for empty/unknown/unsupported.
    pub fn from_ffmpeg(name: &str) -> Option<Primaries> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "bt709" => Primaries::Bt709,
            "bt2020" => Primaries::Bt2020,
            "smpte432" | "display-p3" | "p3-d65" => Primaries::DisplayP3,
            "smpte431" | "dci-p3" => Primaries::DciP3,
            "bt470bg" => Primaries::Bt601_625,
            "smpte170m" | "smpte240m" => Primaries::Bt601_525,
            "bt470m" => Primaries::Bt470M,
            "jedec-p22" | "ebu3213" => Primaries::Ebu3213,
            _ => return None,
        })
    }

    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            Primaries::Bt709 => "bt709",
            Primaries::Bt2020 => "bt2020",
            Primaries::DisplayP3 => "smpte432",
            Primaries::DciP3 => "smpte431",
            Primaries::Bt601_625 => "bt470bg",
            Primaries::Bt601_525 => "smpte170m",
            Primaries::Bt470M => "bt470m",
            Primaries::Ebu3213 => "ebu3213",
        }
    }

    pub fn chromaticities(self) -> Chromaticities {
        let c = |r: [f64; 2], g: [f64; 2], b: [f64; 2], w: [f64; 2]| Chromaticities { r, g, b, w };
        match self {
            Primaries::Bt709 => c([0.640, 0.330], [0.300, 0.600], [0.150, 0.060], D65),
            Primaries::Bt2020 => c([0.708, 0.292], [0.170, 0.797], [0.131, 0.046], D65),
            Primaries::DisplayP3 => c([0.680, 0.320], [0.265, 0.690], [0.150, 0.060], D65),
            Primaries::DciP3 => c([0.680, 0.320], [0.265, 0.690], [0.150, 0.060], [0.314, 0.351]),
            Primaries::Bt601_625 => c([0.640, 0.330], [0.290, 0.600], [0.150, 0.060], D65),
            Primaries::Bt601_525 => c([0.630, 0.340], [0.310, 0.595], [0.155, 0.070], D65),
            Primaries::Bt470M => c([0.670, 0.330], [0.210, 0.710], [0.140, 0.080], [0.310, 0.316]),
            Primaries::Ebu3213 => c([0.630, 0.340], [0.295, 0.605], [0.155, 0.077], D65),
        }
    }

    /// Wider than Rec.709 in a way that matters (gets converted even for SDR).
    pub fn is_wide(self) -> bool {
        matches!(self, Primaries::Bt2020 | Primaries::DisplayP3 | Primaries::DciP3)
    }

    /// Linear RGB to CIE XYZ (Y = luminance, white has Y = 1).
    pub fn rgb_to_xyz(self) -> [[f64; 3]; 3] {
        let c = self.chromaticities();
        let xyz = |p: [f64; 2]| [p[0] / p[1], 1.0, (1.0 - p[0] - p[1]) / p[1]];
        let (r, g, b, w) = (xyz(c.r), xyz(c.g), xyz(c.b), xyz(c.w));
        let m = [[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]];
        let s = mul_v(inv(m), w);
        [
            [m[0][0] * s[0], m[0][1] * s[1], m[0][2] * s[2]],
            [m[1][0] * s[0], m[1][1] * s[1], m[1][2] * s[2]],
            [m[2][0] * s[0], m[2][1] * s[1], m[2][2] * s[2]],
        ]
    }

    /// Luminance weights (the Y row of `rgb_to_xyz`): 0.2126, 0.7152, 0.0722 for Rec.709.
    pub fn luma(self) -> [f32; 3] {
        let y = self.rgb_to_xyz()[1];
        [y[0] as f32, y[1] as f32, y[2] as f32]
    }
}

/// Linear light in `src` primaries to linear light in `dst` primaries, with a Bradford
/// chromatic adaptation when the white points differ (DCI-P3, BT.470 M).
pub fn conversion_matrix(src: Primaries, dst: Primaries) -> Mat3 {
    if src == dst {
        return IDENTITY;
    }
    let to_xyz = src.rgb_to_xyz();
    let from_xyz = inv(dst.rgb_to_xyz());
    let (sw, dw) = (src.chromaticities().w, dst.chromaticities().w);
    let m = if sw == dw { mul(from_xyz, to_xyz) } else { mul(from_xyz, mul(bradford(sw, dw), to_xyz)) };
    m.map(|r| r.map(|v| v as f32))
}

/// Bradford adaptation from white `src` to white `dst` (xy).
fn bradford(src: [f64; 2], dst: [f64; 2]) -> [[f64; 3]; 3] {
    const B: [[f64; 3]; 3] = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
    let xyz = |p: [f64; 2]| [p[0] / p[1], 1.0, (1.0 - p[0] - p[1]) / p[1]];
    let s = mul_v(B, xyz(src));
    let d = mul_v(B, xyz(dst));
    let scale = [[d[0] / s[0], 0.0, 0.0], [0.0, d[1] / s[1], 0.0], [0.0, 0.0, d[2] / s[2]]];
    mul(inv(B), mul(scale, B))
}

pub fn mul3(m: &Mat3, v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

fn mul(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut o = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            o[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    o
}

fn mul_v(a: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| a[i][0] * v[0] + a[i][1] * v[1] + a[i][2] * v[2])
}

fn inv(m: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let [[a, b, c], [d, e, f], [g, h, i]] = m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    let k = 1.0 / det;
    [
        [(e * i - f * h) * k, (c * h - b * i) * k, (b * f - c * e) * k],
        [(f * g - d * i) * k, (a * i - c * g) * k, (c * d - a * f) * k],
        [(d * h - e * g) * k, (b * g - a * h) * k, (a * e - b * d) * k],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_mat(m: Mat3, want: [[f32; 3]; 3], tol: f32) {
        for i in 0..3 {
            for j in 0..3 {
                assert!((m[i][j] - want[i][j]).abs() <= tol, "[{i}][{j}] {} vs {}\n{m:?}", m[i][j], want[i][j]);
            }
        }
    }

    #[test]
    fn bt2087_matrices() {
        // ITU-R BT.2087-0, linear BT.2020 <-> BT.709 (published to 4 places).
        assert_mat(
            conversion_matrix(Primaries::Bt2020, Primaries::Bt709),
            [[1.6605, -0.5876, -0.0728], [-0.1246, 1.1329, -0.0083], [-0.0182, -0.1006, 1.1187]],
            6e-5,
        );
        assert_mat(
            conversion_matrix(Primaries::Bt709, Primaries::Bt2020),
            [[0.6274, 0.3293, 0.0433], [0.0691, 0.9195, 0.0114], [0.0164, 0.0880, 0.8956]],
            6e-5,
        );
    }

    #[test]
    fn display_p3_matrix() {
        // Display P3 to sRGB, as colour-science computes it (RGB_to_RGB, D65 from xy).
        assert_mat(
            conversion_matrix(Primaries::DisplayP3, Primaries::Bt709),
            [[1.224_940_1, -0.224_940_4, 0.0], [-0.042_056_9, 1.042_057_1, 0.0], [-0.019_637_6, -0.078_636_1, 1.098_273_5]],
            1e-5,
        );
    }

    #[test]
    fn luma_weights_and_white() {
        let close3 = |a: [f32; 3], b: [f32; 3]| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-4);
        assert!(close3(Primaries::Bt709.luma(), [0.2126, 0.7152, 0.0722]));
        assert!(close3(Primaries::Bt2020.luma(), [0.2627, 0.6780, 0.0593]));
        // White stays white through every conversion between D65 spaces, and through Bradford
        // for DCI (DCI white lands on D65 white: that is what adaptation means).
        for src in [Primaries::Bt2020, Primaries::DisplayP3, Primaries::DciP3, Primaries::Bt601_525, Primaries::Bt470M] {
            let w = mul3(&conversion_matrix(src, Primaries::Bt709), [1.0; 3]);
            assert!(close3(w, [1.0; 3]), "{src:?} {w:?}");
        }
        // Round trip.
        let a = conversion_matrix(Primaries::Bt2020, Primaries::Bt709);
        let b = conversion_matrix(Primaries::Bt709, Primaries::Bt2020);
        let v = [0.3, 0.6, 0.1];
        assert!(close3(mul3(&b, mul3(&a, v)), v));
    }
}
