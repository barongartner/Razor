//! Every effect, transition and generator Razor knows. The UI builds its controls from these
//! descriptors, the Ask AI tools list them for Claude, and the renderer / audio engine
//! implement each id. One file per domain so agents working on different domains never touch
//! the same file:
//!
//! - `intrinsic.rs`: transform, opacity, volume, pan (on every item)
//! - `video.rs`: blurs, stylize, distort, keying, stabilize, time effects
//! - `color.rs`: basic correction, wheels, curves, LUTs, HSL qualifier, match color
//! - `transitions.rs`: video transitions and the audio crossfade
//! - `generators.rs`: solid, gradient, bars, noise
//! - `audio.rs`: EQ, compressor, limiter, gate, noise removal, reverb, ducking
//! - `ai_audio.rs`: Enhance Speech and Isolate Voice, pre-rendered on the helper (razor-enhance)
//! - `audio_extra.rs`: pitch shift, multiband, voice helpers, modulation, saturation, room tone,
//!   sidechain ducking (implemented by razor-audio-extra)
//!
//! Ids are `razor.<domain>.<name>`. Never rename an id once it ships: project files store it.

mod ai_audio;
mod audio;
mod audio_extra;
mod color;
mod fx_extra;
mod generators;
mod intrinsic;
mod transitions;
mod video;

pub use audio_extra::AUDIO_EXTRA_IDS;

use crate::ids::EffectId;
use crate::sequence::EffectInstance;
use crate::value::{Param, Value};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    Video,
    Audio,
    Transition,
    AudioTransition,
    Generator,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Intrinsic,
    Blur,
    Sharpen,
    Stylize,
    Distort,
    Color,
    Keying,
    Stabilize,
    Time,
    Generate,
    Transition,
    Audio,
    Utility,
}

/// How the UI should show a parameter.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Hint {
    Slider,
    Percent,
    Angle,
    Decibels,
    /// Vec2 in normalized frame coordinates; the UI shows pixels and an on-screen handle.
    Position,
    Color,
    /// Color wheel: Vec2 offset (hue/strength) plus a separate luma slider param.
    Wheel,
    Toggle,
    Choice,
    Curve,
    File,
    Text,
    Points,
    Time,
}

#[derive(Clone, Debug, Serialize)]
pub struct ParamDescriptor {
    pub name: &'static str,
    pub label: &'static str,
    pub default: Value,
    pub min: f64,
    pub max: f64,
    /// Slider soft range when the hard range is huge (UI only).
    pub soft: Option<(f64, f64)>,
    pub step: f64,
    pub unit: &'static str,
    pub hint: Hint,
    pub keyframable: bool,
    pub choices: &'static [&'static str],
    /// One line for the inspector tooltip and for Claude.
    pub help: &'static str,
}

impl ParamDescriptor {
    pub fn float(name: &'static str, label: &'static str, default: f64, min: f64, max: f64) -> Self {
        ParamDescriptor {
            name,
            label,
            default: Value::Float(default),
            min,
            max,
            soft: None,
            step: 0.01,
            unit: "",
            hint: Hint::Slider,
            keyframable: true,
            choices: &[],
            help: "",
        }
    }
    pub fn percent(name: &'static str, label: &'static str, default: f64, min: f64, max: f64) -> Self {
        Self::float(name, label, default, min, max).unit("%").hint(Hint::Percent).step(0.1)
    }
    pub fn angle(name: &'static str, label: &'static str, default: f64) -> Self {
        Self::float(name, label, default, -36000.0, 36000.0).unit("deg").hint(Hint::Angle).soft(-180.0, 180.0)
    }
    pub fn db(name: &'static str, label: &'static str, default: f64, min: f64, max: f64) -> Self {
        Self::float(name, label, default, min, max).unit("dB").hint(Hint::Decibels).step(0.1)
    }
    pub fn toggle(name: &'static str, label: &'static str, default: bool) -> Self {
        ParamDescriptor { default: Value::Bool(default), hint: Hint::Toggle, keyframable: false, ..Self::float(name, label, 0.0, 0.0, 1.0) }
    }
    pub fn choice(name: &'static str, label: &'static str, choices: &'static [&'static str], default: &'static str) -> Self {
        ParamDescriptor {
            default: Value::Choice(default.into()),
            hint: Hint::Choice,
            keyframable: false,
            choices,
            ..Self::float(name, label, 0.0, 0.0, 0.0)
        }
    }
    pub fn color(name: &'static str, label: &'static str, default: crate::value::Rgba) -> Self {
        ParamDescriptor { default: Value::Color(default), hint: Hint::Color, ..Self::float(name, label, 0.0, 0.0, 1.0) }
    }
    pub fn position(name: &'static str, label: &'static str, default: [f64; 2]) -> Self {
        ParamDescriptor { default: Value::Vec2(default), hint: Hint::Position, ..Self::float(name, label, 0.0, -10.0, 10.0) }
    }
    pub fn vec2(name: &'static str, label: &'static str, default: [f64; 2], min: f64, max: f64) -> Self {
        ParamDescriptor { default: Value::Vec2(default), ..Self::float(name, label, 0.0, min, max) }
    }
    pub fn curve(name: &'static str, label: &'static str, default: crate::value::Curve) -> Self {
        ParamDescriptor { default: Value::Curve(default), hint: Hint::Curve, ..Self::float(name, label, 0.0, 0.0, 1.0) }
    }
    pub fn file(name: &'static str, label: &'static str) -> Self {
        ParamDescriptor { default: Value::Path(String::new()), hint: Hint::File, keyframable: false, ..Self::float(name, label, 0.0, 0.0, 0.0) }
    }
    pub fn text(name: &'static str, label: &'static str, default: &'static str) -> Self {
        ParamDescriptor { default: Value::Text(default.into()), hint: Hint::Text, keyframable: false, ..Self::float(name, label, 0.0, 0.0, 0.0) }
    }
    pub fn unit(mut self, u: &'static str) -> Self {
        self.unit = u;
        self
    }
    pub fn hint(mut self, h: Hint) -> Self {
        self.hint = h;
        self
    }
    pub fn step(mut self, s: f64) -> Self {
        self.step = s;
        self
    }
    pub fn soft(mut self, lo: f64, hi: f64) -> Self {
        self.soft = Some((lo, hi));
        self
    }
    pub fn help(mut self, h: &'static str) -> Self {
        self.help = h;
        self
    }
    pub fn fixed(mut self) -> Self {
        self.keyframable = false;
        self
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct EffectDescriptor {
    pub id: &'static str,
    pub name: &'static str,
    pub kind: EffectKind,
    pub category: Category,
    /// One or two sentences: what it does and when to use it. Claude reads this.
    pub description: &'static str,
    pub params: Vec<ParamDescriptor>,
    /// Needs a pre-render pass on the helper (stabilize, optical flow, AI masks).
    pub needs_analysis: bool,
}

impl EffectDescriptor {
    pub fn new(id: &'static str, name: &'static str, kind: EffectKind, category: Category, description: &'static str) -> Self {
        EffectDescriptor { id, name, kind, category, description, params: Vec::new(), needs_analysis: false }
    }
    pub fn param(mut self, p: ParamDescriptor) -> Self {
        self.params.push(p);
        self
    }
    pub fn analysis(mut self) -> Self {
        self.needs_analysis = true;
        self
    }
    pub fn defaults(&self) -> BTreeMap<String, Param> {
        self.params.iter().map(|p| (p.name.to_string(), Param::new(p.default.clone()))).collect()
    }
    pub fn instantiate(&self, id: EffectId) -> EffectInstance {
        EffectInstance { id, kind: self.id.to_string(), enabled: true, params: self.defaults(), mask: None }
    }
    pub fn param_desc(&self, name: &str) -> Option<&ParamDescriptor> {
        self.params.iter().find(|p| p.name == name)
    }
}

struct Registry {
    list: Vec<EffectDescriptor>,
    by_id: HashMap<&'static str, usize>,
}

fn registry() -> &'static Registry {
    static R: OnceLock<Registry> = OnceLock::new();
    R.get_or_init(|| {
        let mut list = Vec::new();
        list.extend(intrinsic::descriptors());
        list.extend(video::descriptors());
        list.extend(color::descriptors());
        list.extend(transitions::descriptors());
        list.extend(generators::descriptors());
        list.extend(audio::descriptors());
        list.extend(ai_audio::descriptors());
        list.extend(audio_extra::descriptors());
        list.extend(fx_extra::descriptors());
        let mut by_id = HashMap::new();
        for (i, d) in list.iter().enumerate() {
            let dup = by_id.insert(d.id, i);
            assert!(dup.is_none(), "duplicate effect id {}", d.id);
        }
        Registry { list, by_id }
    })
}

pub fn get(id: &str) -> Option<&'static EffectDescriptor> {
    let r = registry();
    r.by_id.get(id).map(|&i| &r.list[i])
}

pub fn all() -> &'static [EffectDescriptor] {
    &registry().list
}

pub fn of_kind(kind: EffectKind) -> impl Iterator<Item = &'static EffectDescriptor> {
    all().iter().filter(move |d| d.kind == kind)
}

/// Audio effects razor-enhance renders ahead of time on the render helper (Enhance Speech,
/// Isolate Voice). The engine swaps in their cached audio at the source stage
/// (`razor_enhance::substitute`), so razor-audio has no live processor for them.
pub fn prerendered_audio() -> &'static [&'static str] {
    static IDS: OnceLock<Vec<&'static str>> = OnceLock::new();
    IDS.get_or_init(|| ai_audio::descriptors().iter().map(|d| d.id).collect())
}

/// True for an audio effect that razor-enhance renders ahead of time.
pub fn is_prerendered_audio(id: &str) -> bool {
    prerendered_audio().contains(&id)
}

#[cfg(test)]
mod tests {
    #[test]
    fn prerendered_audio_ids_are_registered_audio_effects() {
        let ids = super::prerendered_audio();
        assert!(ids.contains(&"razor.audio.enhance_speech") && ids.contains(&"razor.audio.isolate_voice"), "{ids:?}");
        for id in ids {
            assert_eq!(super::get(id).map(|d| d.kind), Some(super::EffectKind::Audio), "{id}");
        }
        assert!(!super::is_prerendered_audio("razor.audio.eq"));
    }

    #[test]
    fn registry_loads_and_ids_are_unique() {
        assert!(super::get("razor.transform").is_some());
        for d in super::all() {
            assert!(d.id.starts_with("razor."), "{}", d.id);
            for p in &d.params {
                if !p.choices.is_empty() {
                    assert!(p.choices.contains(&p.default.as_str()), "{}.{} default not in choices", d.id, p.name);
                }
            }
        }
    }
}
