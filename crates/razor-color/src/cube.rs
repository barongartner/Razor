//! `.cube` LUT files (Adobe / Resolve flavour): 1D, 3D, or a 1D shaper followed by a 3D LUT,
//! any size, with DOMAIN_MIN / DOMAIN_MAX or LUT_*_INPUT_RANGE.

use std::fmt;
use std::path::Path;

pub type Rgb = [f32; 3];

#[derive(Clone, Debug, PartialEq)]
pub struct CubeLut {
    pub title: String,
    /// 1D LUT entries (0 when absent).
    pub size_1d: usize,
    pub data_1d: Vec<Rgb>,
    pub min_1d: Rgb,
    pub max_1d: Rgb,
    /// 3D LUT edge length (0 when absent). Entries are red-fastest, then green, then blue.
    pub size_3d: usize,
    pub data_3d: Vec<Rgb>,
    pub min_3d: Rgb,
    pub max_3d: Rgb,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CubeError {
    pub line: usize,
    pub msg: String,
}

impl fmt::Display for CubeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line > 0 { write!(f, "line {}: {}", self.line, self.msg) } else { write!(f, "{}", self.msg) }
    }
}

impl std::error::Error for CubeError {}

fn err(line: usize, msg: impl Into<String>) -> CubeError {
    CubeError { line, msg: msg.into() }
}

fn floats<const N: usize>(line: usize, rest: &str) -> Result<[f32; N], CubeError> {
    let mut out = [0.0; N];
    let mut it = rest.split_whitespace();
    for o in out.iter_mut() {
        let t = it.next().ok_or_else(|| err(line, format!("expected {N} numbers")))?;
        *o = t.parse::<f32>().map_err(|_| err(line, format!("bad number {t:?}")))?;
        if !o.is_finite() {
            return Err(err(line, "number is not finite"));
        }
    }
    Ok(out)
}

impl CubeLut {
    pub fn parse(text: &str) -> Result<CubeLut, CubeError> {
        let mut lut = CubeLut {
            title: String::new(),
            size_1d: 0,
            data_1d: Vec::new(),
            min_1d: [0.0; 3],
            max_1d: [1.0; 3],
            size_3d: 0,
            data_3d: Vec::new(),
            min_3d: [0.0; 3],
            max_3d: [1.0; 3],
        };
        let mut rows: Vec<Rgb> = Vec::new();
        let mut domain: Option<(Rgb, Rgb)> = None;
        for (i, raw) in text.lines().enumerate() {
            let n = i + 1;
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let first = line.as_bytes()[0];
            if first.is_ascii_alphabetic() {
                let (key, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
                let rest = rest.trim();
                match key {
                    "TITLE" => lut.title = rest.trim_matches('"').to_string(),
                    "LUT_1D_SIZE" => {
                        let s: usize = rest.parse().map_err(|_| err(n, "bad LUT_1D_SIZE"))?;
                        if !(2..=65536).contains(&s) {
                            return Err(err(n, format!("LUT_1D_SIZE {s} out of range 2..65536")));
                        }
                        lut.size_1d = s;
                    }
                    "LUT_3D_SIZE" => {
                        let s: usize = rest.parse().map_err(|_| err(n, "bad LUT_3D_SIZE"))?;
                        if !(2..=256).contains(&s) {
                            return Err(err(n, format!("LUT_3D_SIZE {s} out of range 2..256")));
                        }
                        lut.size_3d = s;
                    }
                    "DOMAIN_MIN" => {
                        let v = floats::<3>(n, rest)?;
                        domain = Some((v, domain.map(|d| d.1).unwrap_or([1.0; 3])));
                    }
                    "DOMAIN_MAX" => {
                        let v = floats::<3>(n, rest)?;
                        domain = Some((domain.map(|d| d.0).unwrap_or([0.0; 3]), v));
                    }
                    "LUT_1D_INPUT_RANGE" => {
                        let [a, b] = floats::<2>(n, rest)?;
                        lut.min_1d = [a; 3];
                        lut.max_1d = [b; 3];
                    }
                    "LUT_3D_INPUT_RANGE" => {
                        let [a, b] = floats::<2>(n, rest)?;
                        lut.min_3d = [a; 3];
                        lut.max_3d = [b; 3];
                    }
                    // Other keywords (LUT_IN_VIDEO_RANGE and friends) don't change the data.
                    _ => {}
                }
                continue;
            }
            rows.push(floats::<3>(n, line)?);
        }
        if lut.size_1d == 0 && lut.size_3d == 0 {
            return Err(err(0, "no LUT_1D_SIZE or LUT_3D_SIZE"));
        }
        let want = lut.size_1d + lut.size_3d.pow(3);
        if rows.len() != want {
            return Err(err(0, format!("expected {want} data rows, found {}", rows.len())));
        }
        if let Some((lo, hi)) = domain {
            if lut.size_1d > 0 {
                (lut.min_1d, lut.max_1d) = (lo, hi);
            }
            if lut.size_3d > 0 {
                (lut.min_3d, lut.max_3d) = (lo, hi);
            }
        }
        for (lo, hi) in [(lut.min_1d, lut.max_1d), (lut.min_3d, lut.max_3d)] {
            if (0..3).any(|k| hi[k] <= lo[k]) {
                return Err(err(0, "domain max must be above domain min"));
            }
        }
        lut.data_3d = rows.split_off(lut.size_1d);
        lut.data_1d = rows;
        Ok(lut)
    }

    pub fn load(path: impl AsRef<Path>) -> Result<CubeLut, CubeError> {
        let p = path.as_ref();
        let text = std::fs::read_to_string(p).map_err(|e| err(0, format!("{}: {e}", p.display())))?;
        CubeLut::parse(&text)
    }

    /// An identity 3D LUT of edge `n`.
    pub fn identity_3d(n: usize) -> CubeLut {
        CubeLut::from_fn_3d(n, |c| c)
    }

    /// A 3D LUT sampling `f` on an n x n x n grid over 0..1.
    pub fn from_fn_3d(n: usize, f: impl Fn(Rgb) -> Rgb) -> CubeLut {
        let s = (n - 1) as f32;
        let mut data = Vec::with_capacity(n * n * n);
        for b in 0..n {
            for g in 0..n {
                for r in 0..n {
                    data.push(f([r as f32 / s, g as f32 / s, b as f32 / s]));
                }
            }
        }
        CubeLut {
            title: String::new(),
            size_1d: 0,
            data_1d: Vec::new(),
            min_1d: [0.0; 3],
            max_1d: [1.0; 3],
            size_3d: n,
            data_3d: data,
            min_3d: [0.0; 3],
            max_3d: [1.0; 3],
        }
    }

    /// Writes the LUT back out as .cube text.
    pub fn to_cube_string(&self) -> String {
        use std::fmt::Write;
        let mut s = String::new();
        if !self.title.is_empty() {
            let _ = writeln!(s, "TITLE \"{}\"", self.title);
        }
        if self.size_1d > 0 {
            let _ = writeln!(s, "LUT_1D_SIZE {}", self.size_1d);
            if self.size_3d > 0 {
                let _ = writeln!(s, "LUT_1D_INPUT_RANGE {} {}", self.min_1d[0], self.max_1d[0]);
            }
        }
        if self.size_3d > 0 {
            let _ = writeln!(s, "LUT_3D_SIZE {}", self.size_3d);
            if self.size_1d > 0 {
                let _ = writeln!(s, "LUT_3D_INPUT_RANGE {} {}", self.min_3d[0], self.max_3d[0]);
            }
        }
        if self.size_1d == 0 || self.size_3d == 0 {
            let (lo, hi) = if self.size_3d > 0 { (self.min_3d, self.max_3d) } else { (self.min_1d, self.max_1d) };
            let _ = writeln!(s, "DOMAIN_MIN {} {} {}", lo[0], lo[1], lo[2]);
            let _ = writeln!(s, "DOMAIN_MAX {} {} {}", hi[0], hi[1], hi[2]);
        }
        for r in self.data_1d.iter().chain(&self.data_3d) {
            let _ = writeln!(s, "{:.6} {:.6} {:.6}", r[0], r[1], r[2]);
        }
        s
    }

    /// CPU reference: the 1D shaper (linear interpolation) then the 3D LUT (trilinear).
    pub fn apply(&self, c: Rgb) -> Rgb {
        let mut x = c;
        if self.size_1d > 0 {
            let n = self.size_1d;
            for k in 0..3 {
                let t = ((x[k] - self.min_1d[k]) / (self.max_1d[k] - self.min_1d[k])).clamp(0.0, 1.0) * (n - 1) as f32;
                let i = (t.floor() as usize).min(n - 2);
                let f = t - i as f32;
                x[k] = self.data_1d[i][k] * (1.0 - f) + self.data_1d[i + 1][k] * f;
            }
        }
        if self.size_3d > 0 {
            let n = self.size_3d;
            let mut i = [0usize; 3];
            let mut f = [0.0f32; 3];
            for k in 0..3 {
                let t = ((x[k] - self.min_3d[k]) / (self.max_3d[k] - self.min_3d[k])).clamp(0.0, 1.0) * (n - 1) as f32;
                i[k] = (t.floor() as usize).min(n - 2);
                f[k] = t - i[k] as f32;
            }
            let at = |r: usize, g: usize, b: usize| self.data_3d[r + n * (g + n * b)];
            let mut out = [0.0; 3];
            for (db, wb) in [(0, 1.0 - f[2]), (1, f[2])] {
                for (dg, wg) in [(0, 1.0 - f[1]), (1, f[1])] {
                    for (dr, wr) in [(0, 1.0 - f[0]), (1, f[0])] {
                        let v = at(i[0] + dr, i[1] + dg, i[2] + db);
                        let w = wr * wg * wb;
                        for k in 0..3 {
                            out[k] += v[k] * w;
                        }
                    }
                }
            }
            x = out;
        }
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_3d_with_comments_and_title() {
        let text = "# made by hand\nTITLE \"Test\"\n\nLUT_3D_SIZE 2\nDOMAIN_MIN 0 0 0\nDOMAIN_MAX 1 1 1\n\
                    0 0 0\n1 0 0 # red\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
        let l = CubeLut::parse(text).unwrap();
        assert_eq!(l.title, "Test");
        assert_eq!(l.size_3d, 2);
        assert_eq!(l.data_3d.len(), 8);
        assert_eq!(l.data_3d[1], [1.0, 0.0, 0.0]);
        assert_eq!(l.apply([0.25, 0.5, 0.75]), [0.25, 0.5, 0.75]);
    }

    #[test]
    fn parses_1d_and_domain() {
        let mut text = String::from("LUT_1D_SIZE 3\nDOMAIN_MIN 0 0 0\nDOMAIN_MAX 2 2 2\n");
        for v in [0.0, 0.25, 1.0] {
            text += &format!("{v} {v} {v}\n");
        }
        let l = CubeLut::parse(&text).unwrap();
        assert_eq!(l.size_1d, 3);
        assert_eq!(l.max_1d, [2.0; 3]);
        // Input 1.0 is the middle of a 0..2 domain.
        assert!((l.apply([1.0, 0.5, 2.0])[0] - 0.25).abs() < 1e-6);
        assert!((l.apply([1.0, 0.5, 2.0])[1] - 0.125).abs() < 1e-6);
        assert!((l.apply([1.0, 0.5, 5.0])[2] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn parses_shaper_plus_3d() {
        let mut text = String::from("LUT_1D_SIZE 2\nLUT_1D_INPUT_RANGE 0 4\nLUT_3D_SIZE 2\nLUT_3D_INPUT_RANGE 0 1\n");
        text += "0 0 0\n1 1 1\n";
        text += &CubeLut::identity_3d(2).data_3d.iter().map(|r| format!("{} {} {}\n", r[0], r[1], r[2])).collect::<String>();
        let l = CubeLut::parse(&text).unwrap();
        assert_eq!((l.size_1d, l.size_3d), (2, 2));
        assert_eq!(l.max_1d, [4.0; 3]);
        let out = l.apply([2.0, 1.0, 0.0]);
        assert!((out[0] - 0.5).abs() < 1e-6 && (out[1] - 0.25).abs() < 1e-6 && out[2].abs() < 1e-6);
    }

    #[test]
    fn rejects_bad_files() {
        assert!(CubeLut::parse("0 0 0\n").is_err());
        assert!(CubeLut::parse("LUT_3D_SIZE 2\n0 0 0\n").unwrap_err().msg.contains("expected 8"));
        assert!(CubeLut::parse("LUT_3D_SIZE 1\n").is_err());
        assert!(CubeLut::parse("LUT_3D_SIZE 300\n").is_err());
        let e = CubeLut::parse("LUT_1D_SIZE 2\n0 0 zero\n1 1 1\n").unwrap_err();
        assert_eq!(e.line, 2);
        assert!(CubeLut::parse("LUT_1D_SIZE 2\nDOMAIN_MIN 1 1 1\nDOMAIN_MAX 0 0 0\n0 0 0\n1 1 1\n").is_err());
    }

    #[test]
    fn round_trips_through_text_and_any_size() {
        for n in [2, 3, 17, 33] {
            let l = CubeLut::from_fn_3d(n, |c| [c[0] * 0.9, c[1].powf(1.2), 1.0 - c[2]]);
            let back = CubeLut::parse(&l.to_cube_string()).unwrap();
            assert_eq!(back.size_3d, n);
            for (a, b) in l.data_3d.iter().zip(&back.data_3d) {
                for k in 0..3 {
                    assert!((a[k] - b[k]).abs() < 1e-5);
                }
            }
            // Trilinear on grid points is exact.
            let s = (n - 1) as f32;
            let p = [1.0 / s, 0.0, 1.0];
            let want = [p[0] * 0.9, 0.0, 0.0];
            let got = back.apply(p);
            assert!((got[0] - want[0]).abs() < 1e-5 && got[2].abs() < 1e-5);
        }
    }
}
