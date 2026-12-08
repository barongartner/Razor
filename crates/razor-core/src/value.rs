//! Parameter values, keyframes and easing. Every animatable property in Razor (transform,
//! opacity, effect settings, volume, color wheels) is a `Param`: a static value plus optional
//! keyframes in item-local time.

use crate::time::Time;
use serde::{Deserialize, Serialize};

/// sRGB color, 0..1 per channel, straight (not premultiplied) alpha.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const BLACK: Rgba = Rgba::rgb(0.0, 0.0, 0.0);
    pub const WHITE: Rgba = Rgba::rgb(1.0, 1.0, 1.0);
    pub const TRANSPARENT: Rgba = Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
    pub const fn rgb(r: f32, g: f32, b: f32) -> Rgba {
        Rgba { r, g, b, a: 1.0 }
    }
    pub fn hex(s: &str) -> Option<Rgba> {
        let s = s.trim_start_matches('#');
        let p = |i: usize| u8::from_str_radix(s.get(i..i + 2)?, 16).ok().map(|v| v as f32 / 255.0);
        match s.len() {
            6 => Some(Rgba::rgb(p(0)?, p(2)?, p(4)?)),
            8 => Some(Rgba { r: p(0)?, g: p(2)?, b: p(4)?, a: p(6)? }),
            _ => None,
        }
    }
    pub fn to_hex(self) -> String {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        if self.a >= 1.0 {
            format!("#{:02x}{:02x}{:02x}", c(self.r), c(self.g), c(self.b))
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", c(self.r), c(self.g), c(self.b), c(self.a))
        }
    }
    fn lerp(self, o: Rgba, k: f32) -> Rgba {
        Rgba {
            r: self.r + (o.r - self.r) * k,
            g: self.g + (o.g - self.g) * k,
            b: self.b + (o.b - self.b) * k,
            a: self.a + (o.a - self.a) * k,
        }
    }
}

/// A curve through control points in 0..1 (x sorted), evaluated with monotone cubic
/// interpolation. Used for color curves and hue curves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Curve {
    pub points: Vec<[f64; 2]>,
    /// Hue curves wrap around (x = 0 and x = 1 are the same hue).
    #[serde(default)]
    pub periodic: bool,
}

impl Curve {
    pub fn identity() -> Curve {
        Curve { points: vec![[0.0, 0.0], [1.0, 1.0]], periodic: false }
    }
    pub fn flat(y: f64) -> Curve {
        Curve { points: vec![[0.0, y], [1.0, y]], periodic: true }
    }
    pub fn eval(&self, x: f64) -> f64 {
        let p = &self.points;
        match p.len() {
            0 => x,
            1 => p[0][1],
            _ => {
                if x <= p[0][0] {
                    return p[0][1];
                }
                if x >= p[p.len() - 1][0] {
                    return p[p.len() - 1][1];
                }
                let i = p.windows(2).position(|w| x >= w[0][0] && x <= w[1][0]).unwrap_or(0);
                let slope = |j: usize| -> f64 {
                    let d = |a: usize, b: usize| (p[b][1] - p[a][1]) / (p[b][0] - p[a][0]).max(1e-9);
                    if j == 0 {
                        d(0, 1)
                    } else if j == p.len() - 1 {
                        d(j - 1, j)
                    } else {
                        let (a, b) = (d(j - 1, j), d(j, j + 1));
                        if a * b <= 0.0 { 0.0 } else { 2.0 / (1.0 / a + 1.0 / b) }
                    }
                };
                let (x0, y0, x1, y1) = (p[i][0], p[i][1], p[i + 1][0], p[i + 1][1]);
                let h = (x1 - x0).max(1e-9);
                let t = (x - x0) / h;
                let (m0, m1) = (slope(i) * h, slope(i + 1) * h);
                let t2 = t * t;
                let t3 = t2 * t;
                (2.0 * t3 - 3.0 * t2 + 1.0) * y0
                    + (t3 - 2.0 * t2 + t) * m0
                    + (-2.0 * t3 + 3.0 * t2) * y1
                    + (t3 - t2) * m1
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "v", rename_all = "snake_case")]
pub enum Value {
    Float(f64),
    Int(i64),
    Bool(bool),
    Color(Rgba),
    Vec2([f64; 2]),
    Text(String),
    /// One of the descriptor's `choices`.
    Choice(String),
    Curve(Curve),
    /// A file path (LUT, image).
    Path(String),
    /// Polygon or Bezier mask points, normalized 0..1 frame coordinates.
    Points(Vec<[f64; 2]>),
}

impl Value {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Float(v) => Some(*v),
            Value::Int(v) => Some(*v as f64),
            Value::Bool(b) => Some(*b as i64 as f64),
            _ => None,
        }
    }
    pub fn f(&self) -> f64 {
        self.as_f64().unwrap_or(0.0)
    }
    pub fn as_bool(&self) -> bool {
        match self {
            Value::Bool(b) => *b,
            v => v.as_f64().map(|x| x != 0.0).unwrap_or(false),
        }
    }
    pub fn as_vec2(&self) -> [f64; 2] {
        match self {
            Value::Vec2(v) => *v,
            v => {
                let x = v.f();
                [x, x]
            }
        }
    }
    pub fn as_color(&self) -> Rgba {
        match self {
            Value::Color(c) => *c,
            _ => Rgba::BLACK,
        }
    }
    pub fn as_str(&self) -> &str {
        match self {
            Value::Text(s) | Value::Choice(s) | Value::Path(s) => s,
            _ => "",
        }
    }
    pub fn as_curve(&self) -> Option<&Curve> {
        match self {
            Value::Curve(c) => Some(c),
            _ => None,
        }
    }
    /// Interpolate between two values of the same kind. Kinds that can't blend hold `self`
    /// until k reaches 1.
    pub fn lerp(&self, o: &Value, k: f64) -> Value {
        match (self, o) {
            (Value::Float(a), Value::Float(b)) => Value::Float(a + (b - a) * k),
            (Value::Int(a), Value::Int(b)) => Value::Int((*a as f64 + (*b - *a) as f64 * k).round() as i64),
            (Value::Color(a), Value::Color(b)) => Value::Color(a.lerp(*b, k as f32)),
            (Value::Vec2(a), Value::Vec2(b)) => {
                Value::Vec2([a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k])
            }
            (Value::Points(a), Value::Points(b)) if a.len() == b.len() => Value::Points(
                a.iter()
                    .zip(b)
                    .map(|(p, q)| [p[0] + (q[0] - p[0]) * k, p[1] + (q[1] - p[1]) * k])
                    .collect(),
            ),
            (Value::Curve(a), Value::Curve(b)) if a.points.len() == b.points.len() => Value::Curve(Curve {
                points: a
                    .points
                    .iter()
                    .zip(&b.points)
                    .map(|(p, q)| [p[0] + (q[0] - p[0]) * k, p[1] + (q[1] - p[1]) * k])
                    .collect(),
                periodic: a.periodic,
            }),
            _ => {
                if k >= 1.0 { o.clone() } else { self.clone() }
            }
        }
    }
}

/// How a keyframe eases into the next one.
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Interp {
    /// Jump at the next keyframe.
    Hold,
    #[default]
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    /// CSS-style cubic Bezier: (x1, y1) leaves this key, (x2, y2) enters the next.
    Bezier { x1: f64, y1: f64, x2: f64, y2: f64 },
}

impl Interp {
    pub fn ease(self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Interp::Hold => 0.0,
            Interp::Linear => t,
            Interp::EaseIn => cubic_bezier(0.42, 0.0, 1.0, 1.0, t),
            Interp::EaseOut => cubic_bezier(0.0, 0.0, 0.58, 1.0, t),
            Interp::EaseInOut => cubic_bezier(0.42, 0.0, 0.58, 1.0, t),
            Interp::Bezier { x1, y1, x2, y2 } => cubic_bezier(x1, y1, x2, y2, t),
        }
    }
}

/// y for a given x on the cubic Bezier (0,0)-(x1,y1)-(x2,y2)-(1,1).
pub fn cubic_bezier(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    let bez = |a: f64, b: f64, t: f64| {
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    };
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    let mut t = x;
    for _ in 0..40 {
        let xt = bez(x1, x2, t);
        if (xt - x).abs() < 1e-7 {
            break;
        }
        if xt < x { lo = t } else { hi = t }
        t = (lo + hi) / 2.0;
    }
    bez(y1, y2, t)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Keyframe {
    /// Item-local time (0 is the item's first frame on the timeline).
    pub t: Time,
    pub v: Value,
    #[serde(default)]
    pub interp: Interp,
}

/// A property: a static value, or keyframes when `keys` is not empty.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Param {
    pub value: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<Keyframe>,
}

impl Param {
    pub fn new(value: Value) -> Param {
        Param { value, keys: Vec::new() }
    }
    pub fn animated(&self) -> bool {
        !self.keys.is_empty()
    }
    pub fn eval(&self, t: Time) -> Value {
        let k = &self.keys;
        if k.is_empty() {
            return self.value.clone();
        }
        if t <= k[0].t {
            return k[0].v.clone();
        }
        if t >= k[k.len() - 1].t {
            return k[k.len() - 1].v.clone();
        }
        let i = k.partition_point(|kf| kf.t <= t) - 1;
        let (a, b) = (&k[i], &k[i + 1]);
        let span = (b.t - a.t).0.max(1) as f64;
        let frac = (t - a.t).0 as f64 / span;
        a.v.lerp(&b.v, a.interp.ease(frac))
    }
    /// Add or replace a keyframe at `t` (keys stay sorted).
    pub fn set_key(&mut self, t: Time, v: Value, interp: Interp) {
        match self.keys.binary_search_by(|kf| kf.t.cmp(&t)) {
            Ok(i) => {
                self.keys[i].v = v;
                self.keys[i].interp = interp;
            }
            Err(i) => self.keys.insert(i, Keyframe { t, v, interp }),
        }
    }
    pub fn remove_key(&mut self, t: Time) -> bool {
        let n = self.keys.len();
        self.keys.retain(|kf| kf.t != t);
        n != self.keys.len()
    }
    /// Set the value at `t`: updates the keyframe there when animated, the static value when not.
    pub fn set(&mut self, t: Option<Time>, v: Value) {
        match t {
            Some(t) if self.animated() => {
                let interp = self.keys.iter().find(|k| k.t == t).map(|k| k.interp).unwrap_or_default();
                self.set_key(t, v, interp)
            }
            _ => self.value = v,
        }
    }
    /// Move every keyframe by `d` (used when an item's head is trimmed so keys stay put on screen).
    pub fn shift_keys(&mut self, d: Time) {
        for k in &mut self.keys {
            k.t += d;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyframes_interpolate() {
        let mut p = Param::new(Value::Float(0.0));
        p.set_key(Time::from_secs(0.0), Value::Float(0.0), Interp::Linear);
        p.set_key(Time::from_secs(2.0), Value::Float(100.0), Interp::Linear);
        assert!((p.eval(Time::from_secs(1.0)).f() - 50.0).abs() < 1e-9);
        assert_eq!(p.eval(Time::from_secs(5.0)).f(), 100.0);
        p.keys[0].interp = Interp::EaseInOut;
        let mid = p.eval(Time::from_secs(1.0)).f();
        assert!((mid - 50.0).abs() < 1e-3, "ease in-out is symmetric: {mid}");
        assert!(p.eval(Time::from_secs(0.4)).f() < 20.0);
    }

    #[test]
    fn curve_identity() {
        let c = Curve::identity();
        for x in [0.0, 0.25, 0.5, 1.0] {
            assert!((c.eval(x) - x).abs() < 1e-9);
        }
    }
}
