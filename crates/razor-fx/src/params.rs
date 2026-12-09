//! Parameter access with registry defaults, so a project saved before a parameter existed
//! still renders with the parameter's default instead of zero.

use razor_core::registry::{self, EffectDescriptor};
use razor_core::{Rgba, Value};
use std::collections::BTreeMap;

pub(crate) struct Params<'a> {
    map: &'a BTreeMap<String, Value>,
    desc: Option<&'static EffectDescriptor>,
}

impl<'a> Params<'a> {
    pub(crate) fn new(kind: &str, map: &'a BTreeMap<String, Value>) -> Params<'a> {
        Params { map, desc: registry::get(kind) }
    }

    pub(crate) fn get(&self, name: &str) -> Option<&'a Value> {
        if let Some(v) = self.map.get(name) {
            return Some(v);
        }
        self.desc.and_then(|d| d.param_desc(name)).map(|p| &p.default)
    }

    pub(crate) fn f(&self, name: &str) -> f32 {
        let v = self.get(name).map(|v| v.f()).unwrap_or(0.0) as f32;
        if v.is_finite() { v } else { 0.0 }
    }

    pub(crate) fn b(&self, name: &str) -> bool {
        self.get(name).map(|v| v.as_bool()).unwrap_or(false)
    }

    pub(crate) fn s(&self, name: &str) -> &'a str {
        self.get(name).map(|v| v.as_str()).unwrap_or("")
    }

    pub(crate) fn color(&self, name: &str) -> Rgba {
        self.get(name).map(|v| v.as_color()).unwrap_or(Rgba::BLACK)
    }

    /// A point param; a non-finite one (degenerate keyframe math) falls back to the default.
    pub(crate) fn v2(&self, name: &str) -> [f32; 2] {
        let finite = |v: &[f64; 2]| v.iter().all(|c| c.is_finite());
        let v = self.map.get(name).map(|v| v.as_vec2()).filter(finite);
        let v = v.or_else(|| self.desc.and_then(|d| d.param_desc(name)).map(|p| p.default.as_vec2())).filter(finite).unwrap_or([0.0, 0.0]);
        [v[0] as f32, v[1] as f32]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back_to_registry_default() {
        let mut m = BTreeMap::new();
        m.insert("radius".to_string(), Value::Float(25.0));
        let p = Params::new("razor.blur.gaussian", &m);
        assert_eq!(p.f("radius"), 25.0);
        assert_eq!(p.s("direction"), "both");
        assert!(p.b("repeat_edges"));
        assert_eq!(p.f("nope"), 0.0);
    }
}
