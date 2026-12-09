//! Effect parameters and keyframes as Premiere stores them.
//!
//! A parameter's static value sits in `StartKeyframe`: `-91445760000000000,<value>,0,0,...`
//! (the huge negative time means "before everything"). Audio parameters may carry it in
//! `CurrentValue` instead. An animated parameter has `<Keyframes>`: entries separated by `;`,
//! each `ticks,value,interp,interp2,inSlope,inInfluence,outSlope,outInfluence` (2D points add
//! six more fields). Values are `50.` for numbers, `true`/`false`, or `x:y` for points.
//! Interpolation codes: 0 linear, 1/2/3 the old ease in/out/both, 4 hold, 5 bezier, 6 to 8 time
//! remapping. Slopes are value units per second; influences are fractions of the gap.

use crate::graph::Graph;
use crate::xml::El;
use razor_core::{Interp, Keyframe, Param, Time, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum PValue {
    Num(f64),
    Bool(bool),
    Point(f64, f64),
    Other(String),
}

impl PValue {
    pub fn parse(field: &str) -> PValue {
        let f = field.trim();
        match f {
            "true" => return PValue::Bool(true),
            "false" => return PValue::Bool(false),
            _ => {}
        }
        if let Some((x, y)) = f.split_once(':') {
            if let (Some(x), Some(y)) = (num(x), num(y)) {
                return PValue::Point(x, y);
            }
        }
        match num(f) {
            Some(v) => PValue::Num(v),
            None => PValue::Other(f.to_string()),
        }
    }
    pub fn num(&self) -> Option<f64> {
        match self {
            PValue::Num(v) => Some(*v),
            PValue::Bool(b) => Some(*b as i32 as f64),
            _ => None,
        }
    }
    pub fn bool(&self) -> Option<bool> {
        match self {
            PValue::Bool(b) => Some(*b),
            PValue::Num(v) => Some(*v != 0.0),
            _ => None,
        }
    }
    pub fn point(&self) -> Option<[f64; 2]> {
        match self {
            PValue::Point(x, y) => Some([*x, *y]),
            _ => None,
        }
    }
}

/// Premiere writes `50.` for 50 and once in a while (Premiere Elements) a decimal comma.
fn num(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    s.parse::<f64>().ok().or_else(|| s.replace(',', ".").parse::<f64>().ok()).filter(|v| v.is_finite())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub ticks: i64,
    pub value: PValue,
    pub interp: u32,
    pub in_slope: f64,
    pub in_influence: f64,
    pub out_slope: f64,
    pub out_influence: f64,
}

/// One keyframe entry. `None` when the time or value can't be read.
pub fn parse_entry(entry: &str) -> Option<Key> {
    let f: Vec<&str> = entry.split(',').collect();
    if f.len() < 2 {
        return None;
    }
    let ticks = f[0].trim().parse::<i64>().ok()?;
    let value = PValue::parse(f[1]);
    let g = |i: usize| f.get(i).and_then(|s| num(s));
    Some(Key {
        ticks,
        value,
        interp: f.get(2).and_then(|s| s.trim().parse::<u32>().ok()).unwrap_or(0),
        in_slope: g(4).unwrap_or(0.0),
        in_influence: g(5).unwrap_or(1.0 / 6.0),
        out_slope: g(6).unwrap_or(0.0),
        out_influence: g(7).unwrap_or(1.0 / 6.0),
    })
}

/// Every entry of a `<Keyframes>` string, in time order.
pub fn parse_keys(text: &str) -> Vec<Key> {
    let mut v: Vec<Key> = text.split(';').filter(|e| !e.trim().is_empty()).filter_map(parse_entry).collect();
    v.sort_by_key(|k| k.ticks);
    v.dedup_by_key(|k| k.ticks);
    v
}

/// A parameter object (`VideoComponentParam`, `PointComponentParam`, `AudioComponentParam`, ...).
#[derive(Clone, Debug, Default)]
pub struct ParamData {
    pub name: String,
    pub id: Option<u32>,
    pub class: String,
    pub value: Option<PValue>,
    pub keys: Vec<Key>,
    /// Base64 payload (`StartKeyframeValue`): text layers, masks, Lumetri blobs.
    pub blob: Option<Vec<u8>>,
}

impl ParamData {
    pub fn read<'a>(g: &Graph<'a>, e: El<'a>) -> ParamData {
        let value = e
            .child_text("StartKeyframe")
            .and_then(|s| s.split(',').nth(1).map(PValue::parse))
            .or_else(|| e.child_text("CurrentValue").map(PValue::parse));
        let keys = e.child_text("Keyframes").map(parse_keys).unwrap_or_default();
        let blob = e.child("StartKeyframeValue").and_then(|b| g.blob(b));
        ParamData {
            name: e.child_text("Name").unwrap_or("").to_string(),
            id: e.child_text("ParameterID").and_then(|s| s.parse().ok()),
            class: e.attr("ClassID").unwrap_or("").to_string(),
            value,
            keys,
            blob,
        }
    }
    pub fn animated(&self) -> bool {
        self.keys.len() > 1 || (self.keys.len() == 1 && self.value.is_none())
    }
    /// The value at rest: the static value, or the first key's.
    pub fn base(&self) -> Option<&PValue> {
        self.value.as_ref().or_else(|| self.keys.first().map(|k| &k.value))
    }
}

/// The parameters of a component (`Component/Params/Param` refs), in order.
pub fn params<'a>(g: &Graph<'a>, component: El<'a>) -> Vec<ParamData> {
    let inner = component.child("Component").or_else(|| component.path("AudioComponent/Component"));
    let Some(inner) = inner else { return Vec::new() };
    let Some(list) = inner.child("Params") else { return Vec::new() };
    list.children_named("Param").filter_map(|p| g.deref(p)).map(|p| ParamData::read(g, p)).collect()
}

/// Bezier handles for the segment from key `a` to key `b`, from Premiere's speed and influence
/// (the After Effects model). `dv` is the value change over the segment (distance for points).
fn bezier(a: &Key, b: &Key, dt_secs: f64, dv: f64) -> Interp {
    let clamp = |x: f64| x.clamp(0.0, 1.0);
    let x1 = clamp(if a.out_influence > 0.0 { a.out_influence } else { 1.0 / 3.0 });
    let x2 = clamp(1.0 - if b.in_influence > 0.0 { b.in_influence } else { 1.0 / 3.0 });
    if dv.abs() < 1e-12 || dt_secs <= 0.0 {
        return Interp::Bezier { x1, y1: 0.0, x2, y2: 1.0 };
    }
    let y1 = a.out_slope * x1 * dt_secs / dv;
    let y2 = 1.0 - b.in_slope * (1.0 - x2) * dt_secs / dv;
    if y1.is_finite() && y2.is_finite() {
        Interp::Bezier { x1, y1, x2, y2 }
    } else {
        Interp::EaseInOut
    }
}

/// How Razor eases from key `i` to the next one.
pub fn interp_for(keys: &[Key], i: usize, secs_of: impl Fn(i64) -> f64) -> Interp {
    let a = &keys[i];
    match a.interp {
        4 => Interp::Hold,
        1 => Interp::EaseIn,
        2 => Interp::EaseOut,
        3 => Interp::EaseInOut,
        5 => match keys.get(i + 1) {
            Some(b) => {
                let dv = match (&a.value, &b.value) {
                    (PValue::Point(x0, y0), PValue::Point(x1, y1)) => ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt(),
                    (va, vb) => vb.num().unwrap_or(0.0) - va.num().unwrap_or(0.0),
                };
                bezier(a, b, secs_of(b.ticks) - secs_of(a.ticks), dv)
            }
            None => Interp::Linear,
        },
        _ => Interp::Linear,
    }
}

/// Build a Razor parameter from Premiere data. `conv` turns a Premiere value into Razor's
/// units; `local` turns keyframe ticks into item-local time. Keys whose value doesn't convert
/// are skipped (and counted in the return value).
pub fn to_param(p: &ParamData, conv: &dyn Fn(&PValue) -> Option<Value>, local: &dyn Fn(i64) -> Time, fallback: Value) -> (Param, usize) {
    let base = p.base().and_then(|v| conv(v)).unwrap_or(fallback);
    let mut param = Param::new(base);
    let mut dropped = 0;
    if p.animated() {
        let secs = |t: i64| t as f64 / crate::ticks::TICKS_PER_SECOND as f64;
        for (i, k) in p.keys.iter().enumerate() {
            match conv(&k.value) {
                Some(v) => {
                    let t = local(k.ticks);
                    let interp = interp_for(&p.keys, i, secs);
                    // Keys landing on the same flick after conversion: the later one wins.
                    param.keys.retain(|x: &Keyframe| x.t != t);
                    param.keys.push(Keyframe { t, v, interp });
                }
                None => dropped += 1,
            }
        }
        param.keys.sort_by_key(|k| k.t);
        if let Some(first) = param.keys.first() {
            param.value = first.v.clone();
        }
    }
    (param, dropped)
}

/// Standard base64 (Premiere's `Encoding="base64"` blobs). Whitespace is ignored.
pub fn base64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Premiere's audio "Level" is a linear gain where 1.0 is +15 dB (so 0.1778 is 0 dB).
pub fn level_to_db(v: f64) -> f64 {
    if v <= 0.0 { -96.0 } else { (20.0 * v.log10() + 15.0).clamp(-96.0, 15.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values() {
        assert_eq!(PValue::parse("50."), PValue::Num(50.0));
        assert_eq!(PValue::parse("112.578628540039"), PValue::Num(112.578628540039));
        assert_eq!(PValue::parse("true"), PValue::Bool(true));
        assert_eq!(PValue::parse("0.5:0.25"), PValue::Point(0.5, 0.25));
        assert_eq!(PValue::parse("4"), PValue::Num(4.0));
        assert_eq!(PValue::parse("0,5"), PValue::Num(0.5));
    }

    #[test]
    fn keyframe_string() {
        // From a real Premiere opacity: linear, hold, bezier, bezier.
        let k = parse_keys("127008000000,25.,0,0,0,0.16666666666666666,50,0.16666666666666666;381024000000,75.,4,0,50,0.16666666666666666,0,0.33333333333333331;635040000000,50.,5,0,0,0.16666666666666666,40,0.16666666666666666;889056000000,90.,5,0,40,0.16666666666666666,0,0.16666666666666666;");
        assert_eq!(k.len(), 4);
        assert_eq!(k[0].ticks, 127_008_000_000);
        assert_eq!(k[1].value, PValue::Num(75.0));
        assert_eq!(k[1].interp, 4);
        let secs = |t: i64| t as f64 / 254_016_000_000.0;
        assert_eq!(interp_for(&k, 0, secs), Interp::Linear);
        assert_eq!(interp_for(&k, 1, secs), Interp::Hold);
        match interp_for(&k, 2, secs) {
            Interp::Bezier { x1, y1, x2, y2 } => {
                // 50 to 90 over one second at a steady 40 per second: handles on the line.
                assert!((x1 - 1.0 / 6.0).abs() < 1e-9 && (y1 - 1.0 / 6.0).abs() < 1e-9);
                assert!((x2 - 5.0 / 6.0).abs() < 1e-9 && (y2 - 5.0 / 6.0).abs() < 1e-9);
            }
            other => panic!("{other:?}"),
        }
        // Linear expressed as a bezier: slope equals the average rate, handles on the line.
        let lin = parse_keys("0,0.,5,0,0,0.25,10,0.25;254016000000,10.,5,0,10,0.25,0,0.25");
        match interp_for(&lin, 0, secs) {
            Interp::Bezier { x1, y1, x2, y2 } => {
                assert!((x1 - y1).abs() < 1e-9 && (x2 - y2).abs() < 1e-9);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn point_keys_have_fourteen_fields() {
        let k = parse_keys("0,0.25:0.75,0,0,0,0.16666666666666666,0,0.16666666666666666,5,4,0,0,0,0;");
        assert_eq!(k[0].value, PValue::Point(0.25, 0.75));
    }

    #[test]
    fn level_db() {
        assert!((level_to_db(0.17782793939114) - 0.0).abs() < 1e-6);
        assert!((level_to_db(1.0) - 15.0).abs() < 1e-9);
        assert!((level_to_db(0.0562341325) - (-10.0)).abs() < 1e-6);
        assert_eq!(level_to_db(0.0), -96.0);
    }

    #[test]
    fn base64_decodes() {
        assert_eq!(base64("AAAAAAEAAAA=").unwrap(), vec![0, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64("aGVsbG8gd29ybGQ").unwrap(), b"hello world");
    }
}
