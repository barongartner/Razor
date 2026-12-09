//! Clip effects. A track item's `ClipTrackItem/ComponentOwner/Components` points at a
//! component chain; each component is a `VideoFilterComponent` (`MatchName`, then
//! `Component/Params`) or an `AudioFilterComponent` (`FilterMatchName`, then
//! `AudioComponent/Component/Params`). Untouched Motion, Opacity and Volume aren't written at
//! all (the chain says `DefaultMotion` and friends), so a missing component means defaults.
//!
//! Mapped: Motion (position, scale, uniform scale, rotation, anchor), Opacity (opacity, blend
//! mode), Crop, Gaussian Blur, Horizontal and Vertical Flip, Volume (level). Text layers become
//! titles (see `seq.rs`). Everything else is reported.

use crate::graph::Graph;
use crate::report::ImportReport;
use crate::ticks::ticks_to_time;
use crate::values::{self, PValue, ParamData};
use crate::xml::El;
use razor_core::*;

#[derive(Clone, Debug)]
pub struct Comp {
    pub match_name: String,
    pub display: String,
    pub instance: String,
    pub bypass: bool,
    pub params: Vec<ParamData>,
    /// Masks drawn on this effect (`SubComponents`).
    pub masks: usize,
}

impl Comp {
    pub fn by_id(&self, id: u32) -> Option<&ParamData> {
        self.params.iter().find(|p| p.id == Some(id))
    }
    pub fn by_name(&self, name: &str) -> Option<&ParamData> {
        self.params.iter().find(|p| p.name.eq_ignore_ascii_case(name))
    }
    pub fn label(&self) -> &str {
        if !self.display.is_empty() { &self.display } else { &self.match_name }
    }
}

/// Components of the chain a `Components` (or `ComponentOwner/Components`) element points at.
pub fn chain<'a>(g: &Graph<'a>, chain_ref: Option<El<'a>>) -> Vec<Comp> {
    let Some(chain) = chain_ref.and_then(|r| g.deref(r)) else { return Vec::new() };
    let Some(list) = chain.path("ComponentChain/Components") else { return Vec::new() };
    list.children_named("Component").filter_map(|c| g.deref(c)).map(|c| read_comp(g, c)).collect()
}

pub fn read_comp<'a>(g: &Graph<'a>, c: El<'a>) -> Comp {
    let inner = c.child("Component").or_else(|| c.path("AudioComponent/Component")).or_else(|| c.path("PanProcessor/AudioComponent/Component"));
    let t = |n: &str| inner.and_then(|i| i.child_text(n)).unwrap_or("").to_string();
    Comp {
        match_name: c.child_text("MatchName").or_else(|| c.child_text("FilterMatchName")).unwrap_or(c.name()).to_string(),
        display: t("DisplayName"),
        instance: t("InstanceName"),
        bypass: crate::project::is_true(inner.and_then(|i| i.child_text("Bypass"))),
        params: values::params(g, c),
        masks: c.child("SubComponents").map(|s| s.children_named("SubComponent").count()).unwrap_or(0),
    }
}

/// Keyframe placement for one item.
pub struct Timing {
    /// |speed|; keyframes count clip time, so a 2x clip's keys land twice as fast.
    pub speed: f64,
}

impl Timing {
    pub fn local(&self, ticks: i64) -> Time {
        let t = ticks_to_time(ticks);
        if (self.speed - 1.0).abs() < 1e-9 || self.speed <= 0.0 { t } else { t.scale(1.0 / self.speed) }
    }
}

fn set(e: &mut EffectInstance, name: &str, (param, dropped): (Param, usize), counts: &mut usize, r: &mut ImportReport, ctx: &str) {
    if param.animated() {
        *counts += 1;
    }
    if dropped > 0 {
        r.warn("keyframes", ctx, format!("{dropped} keyframes on {} couldn't be read", name));
    }
    e.params.insert(name.to_string(), param);
}

fn f(v: &PValue) -> Option<Value> {
    v.num().map(Value::Float)
}

/// Premiere blend mode (the GUI popup's value) to Razor's, or `None` when Razor has no match.
pub fn blend_mode(v: i64) -> Option<&'static str> {
    Some(match v {
        0 => "normal",
        3 => "darken",
        4 => "multiply",
        5 => "color_burn",
        9 => "lighten",
        10 => "screen",
        11 => "color_dodge",
        12 => "add", // Linear Dodge (Add)
        15 => "overlay",
        16 => "soft_light",
        17 => "hard_light",
        23 => "difference",
        _ => return None,
    })
}

pub fn blend_name(v: i64) -> &'static str {
    match v {
        1 => "Dissolve",
        6 => "Linear Burn",
        7 => "Darker Color",
        13 => "Lighter Color",
        18 => "Vivid Light",
        19 => "Linear Light",
        20 => "Pin Light",
        21 => "Hard Mix",
        24 => "Exclusion",
        25 => "Subtract",
        26 => "Divide",
        28 => "Hue",
        29 => "Saturation",
        30 => "Color",
        31 => "Luminosity",
        _ => "an unknown mode",
    }
}

/// Apply a video item's components: Motion and Opacity fill the intrinsic transform and opacity,
/// the rest map to Razor effects or get reported. Text components are skipped (the caller
/// turns them into the title).
pub fn apply_video(p: &Project, item: &mut Item, comps: &[Comp], tm: &Timing, r: &mut ImportReport, ctx: &str, keyed: &mut usize) {
    for c in comps {
        if c.masks > 0 {
            r.warn("mask", ctx, format!("{} mask(s) on '{}' aren't imported; the effect covers the whole frame", c.masks, c.label()));
        }
        match c.match_name.as_str() {
            "AE.ADBE Motion" => motion(item, c, tm, r, ctx, keyed),
            "AE.ADBE Opacity" => opacity(item, c, tm, r, ctx, keyed),
            "AE.ADBE Text" => {}
            "AE.ADBE Crop" => crop(item, c, tm, r, ctx, keyed),
            m if m.starts_with("AE.ADBE Gaussian Blur") || m == "AE.ADBE Fast Blur" || m == "AE.ADBE Box Blur2" || c.display == "Gaussian Blur" => {
                blur(p, item, c, tm, r, ctx, keyed)
            }
            m if m.contains("Flip") || c.display.ends_with("Flip") => {
                let Some(t) = item.effect_mut("razor.transform") else { continue };
                let key = if m.contains("Vertical") || c.display.starts_with("Vertical") { "flip_v" } else { "flip_h" };
                if !c.bypass {
                    t.params.insert(key.into(), Param::new(Value::Bool(true)));
                }
            }
            "AE.ADBE Lumetri" => r.warn("effect", ctx, "Lumetri Color isn't imported yet; redo the grade in Razor's color page"),
            _ => r.warn("effect", ctx, format!("effect '{}' ({}) isn't imported", c.label(), c.match_name)),
        }
    }
}

fn motion(item: &mut Item, c: &Comp, tm: &Timing, r: &mut ImportReport, ctx: &str, keyed: &mut usize) {
    let Some(t) = item.effect_mut("razor.transform") else { return };
    if c.bypass {
        r.info("effect", ctx, "Motion was switched off in Premiere; Razor's transform stays on with the same values");
    }
    let loc = |x: i64| tm.local(x);
    let pt = |v: &PValue| v.point().map(Value::Vec2);
    if let Some(p) = c.by_id(1).or_else(|| c.by_name("Position")) {
        set(t, "position", values::to_param(p, &pt, &loc, Value::Vec2([0.5, 0.5])), keyed, r, ctx);
    }
    let uniform = c.by_id(4).and_then(|p| p.base()).and_then(|v| v.bool()).unwrap_or(true);
    let scale = c.by_id(2).or_else(|| c.by_name("Scale"));
    let width = c.by_id(3).or_else(|| c.by_name("Scale Width"));
    if uniform {
        if let Some(s) = scale {
            set(t, "scale", values::to_param(s, &f, &loc, Value::Float(100.0)), keyed, r, ctx);
        }
    } else {
        // Premiere's Scale becomes the height when uniform scale is off.
        t.params.insert("scale".into(), Param::new(Value::Float(100.0)));
        if let Some(s) = scale {
            set(t, "scale_y", values::to_param(s, &f, &loc, Value::Float(100.0)), keyed, r, ctx);
        }
        if let Some(w) = width {
            set(t, "scale_x", values::to_param(w, &f, &loc, Value::Float(100.0)), keyed, r, ctx);
        }
    }
    if let Some(p) = c.by_id(5).or_else(|| c.by_name("Rotation")) {
        set(t, "rotation", values::to_param(p, &f, &loc, Value::Float(0.0)), keyed, r, ctx);
    }
    if let Some(p) = c.by_id(6).or_else(|| c.by_name("Anchor Point")) {
        set(t, "anchor", values::to_param(p, &pt, &loc, Value::Vec2([0.5, 0.5])), keyed, r, ctx);
    }
    if let Some(v) = c.by_id(7).and_then(|p| p.base()).and_then(|v| v.num()) {
        if v != 0.0 {
            r.info("effect", ctx, "Motion's anti-flicker filter isn't imported");
        }
    }
}

fn opacity(item: &mut Item, c: &Comp, tm: &Timing, r: &mut ImportReport, ctx: &str, keyed: &mut usize) {
    let Some(o) = item.effect_mut("razor.opacity") else { return };
    let loc = |x: i64| tm.local(x);
    if let Some(p) = c.by_id(1).or_else(|| c.by_name("Opacity")) {
        set(o, "opacity", values::to_param(p, &f, &loc, Value::Float(100.0)), keyed, r, ctx);
    }
    // ParameterID 3 is the blend popup the Premiere UI writes (2 is the scripting twin).
    let mode = c.by_id(3).or_else(|| c.params.iter().find(|p| p.name == "Blend Mode")).and_then(|p| p.base()).and_then(|v| v.num());
    if let Some(m) = mode {
        let m = m as i64;
        match blend_mode(m) {
            Some(b) => {
                o.params.insert("blend".into(), Param::new(Value::Choice(b.into())));
            }
            None => r.warn("blend_mode", ctx, format!("blend mode {} has no Razor match; using Normal", blend_name(m))),
        }
    }
    if c.bypass {
        r.warn("effect", ctx, "Opacity was switched off in Premiere; imported as fully visible");
        o.params.insert("opacity".into(), Param::new(Value::Float(100.0)));
    }
}

fn crop(item: &mut Item, c: &Comp, tm: &Timing, r: &mut ImportReport, ctx: &str, keyed: &mut usize) {
    if c.bypass {
        r.info("effect", ctx, "Crop was switched off in Premiere; left out");
        return;
    }
    let Some(t) = item.effect_mut("razor.transform") else { return };
    let loc = |x: i64| tm.local(x);
    for (id, name, key) in [(1, "Left", "crop_left"), (2, "Top", "crop_top"), (3, "Right", "crop_right"), (4, "Bottom", "crop_bottom")] {
        if let Some(p) = c.by_id(id).or_else(|| c.by_name(name)) {
            set(t, key, values::to_param(p, &f, &loc, Value::Float(0.0)), keyed, r, ctx);
        }
    }
    if c.by_id(5).and_then(|p| p.base()).and_then(|v| v.bool()).unwrap_or(false) {
        r.warn("effect", ctx, "Crop's Zoom option isn't imported");
    }
    if c.by_id(6).and_then(|p| p.base()).and_then(|v| v.num()).unwrap_or(0.0) != 0.0 {
        r.warn("effect", ctx, "Crop's edge feather isn't imported");
    }
}

fn blur(p: &Project, item: &mut Item, c: &Comp, tm: &Timing, r: &mut ImportReport, ctx: &str, keyed: &mut usize) {
    let Some(mut e) = p.new_effect("razor.blur.gaussian") else {
        r.warn("effect", ctx, format!("'{}' has no Razor effect to land on", c.label()));
        return;
    };
    e.enabled = !c.bypass;
    let loc = |x: i64| tm.local(x);
    // Classic Gaussian Blur: 1 Blurriness, 2 Blur Dimensions, 3 Repeat Edge Pixels. The 2026
    // Gaussian Blur (`AE.Impact_Blur_FX`) calls its strength Amount.
    let classic = c.match_name.starts_with("AE.ADBE");
    if let Some(b) = c.by_name("Blurriness").or_else(|| c.by_name("Amount")).or_else(|| if classic { c.by_id(1) } else { None }) {
        set(&mut e, "radius", values::to_param(b, &f, &loc, Value::Float(10.0)), keyed, r, ctx);
    }
    if let Some(d) = c.by_name("Blur Dimensions").or_else(|| if classic { c.by_id(2) } else { None }).and_then(|p| p.base()).and_then(|v| v.num()) {
        let dir = match d as i64 {
            2 => "horizontal",
            3 => "vertical",
            _ => "both",
        };
        e.params.insert("direction".into(), Param::new(Value::Choice(dir.into())));
    }
    if let Some(rep) = c.by_name("Repeat Edge Pixels").or_else(|| if classic { c.by_id(3) } else { None }).and_then(|p| p.base()).and_then(|v| v.bool()) {
        e.params.insert("repeat_edges".into(), Param::new(Value::Bool(rep)));
    }
    if c.match_name != "AE.ADBE Gaussian Blur 2" {
        r.info("effect", ctx, format!("'{}' imported as Gaussian Blur", c.label()));
    }
    item.effects.push(e);
}

/// Audio clip components: Volume's level (with keyframes) lands on `razor.volume`.
pub fn apply_audio(item: &mut Item, comps: &[Comp], tm: &Timing, r: &mut ImportReport, ctx: &str, keyed: &mut usize) {
    for c in comps {
        let m = c.match_name.as_str();
        if m.starts_with("Internal Volume") || c.display == "Volume" {
            let Some(v) = item.effect_mut("razor.volume") else { continue };
            let loc = |x: i64| tm.local(x);
            let db = |v: &PValue| v.num().map(|x| Value::Float(values::level_to_db(x)));
            if let Some(level) = c.by_name("Level").or_else(|| c.params.get(1)) {
                set(v, "level", values::to_param(level, &db, &loc, Value::Float(0.0)), keyed, r, ctx);
            }
            if c.bypass || c.by_name("Bypass").and_then(|p| p.base()).and_then(|v| v.bool()).unwrap_or(false) {
                v.enabled = false;
            }
        } else if m.starts_with("Internal Channel Volume") {
            // Channel levels use the same scale as Level (0.1778 is 0 dB); the first param is
            // the bypass switch.
            let changed = c.params.iter().skip(1).any(|p| {
                p.animated() || matches!(p.base(), Some(PValue::Num(x)) if values::level_to_db(*x).abs() > 0.01)
            });
            if changed {
                r.warn("audio", ctx, "per-channel volume isn't imported");
            }
        } else {
            r.warn("effect", ctx, format!("audio effect '{}' ({m}) isn't imported", c.label()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_modes_map() {
        assert_eq!(blend_mode(0), Some("normal"));
        assert_eq!(blend_mode(10), Some("screen"));
        assert_eq!(blend_mode(12), Some("add"));
        assert_eq!(blend_mode(15), Some("overlay"));
        assert_eq!(blend_mode(21), None);
        for m in 0..32 {
            if let Some(b) = blend_mode(m) {
                assert!(razor_core::registry::get("razor.opacity").unwrap().param_desc("blend").unwrap().choices.contains(&b));
            }
        }
    }

    #[test]
    fn timing_scales_with_speed() {
        let t = Timing { speed: 2.0 };
        assert_eq!(t.local(254_016_000_000), Time::from_secs(0.5));
        let n = Timing { speed: 1.0 };
        assert_eq!(n.local(8_475_667_200), Time::from_frames(1, Rate::FPS_29_97));
    }
}
