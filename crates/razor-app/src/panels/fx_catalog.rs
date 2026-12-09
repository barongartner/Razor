//! Where every registry entry sits in the Effects browser: its group and section (the readable
//! subheading), the length a transition gets when it's dropped, and how its preview thumbnail
//! is made (which sample picture it runs on, and parameter tweaks so a 160 px preview shows
//! what the effect does). The browser, the preview renderer (`wire/previews.rs`) and the
//! registry test below all read this table, so a new effect id that isn't listed here fails
//! `every_registry_id_has_a_browser_entry`.

use razor_core::{Rgba, Value};
use razor_core::registry::{self, Category, EffectDescriptor};

/// Top-level groups, in browser order.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    VideoEffects,
    Color,
    AudioEffects,
    VideoTransitions,
    AudioTransitions,
    Generators,
}

impl Group {
    pub const ALL: [Group; 6] = [Group::VideoEffects, Group::Color, Group::AudioEffects, Group::VideoTransitions, Group::AudioTransitions, Group::Generators];

    pub fn name(self) -> &'static str {
        match self {
            Group::VideoEffects => "Video Effects",
            Group::Color => "Color",
            Group::AudioEffects => "Audio Effects",
            Group::VideoTransitions => "Video Transitions",
            Group::AudioTransitions => "Audio Transitions",
            Group::Generators => "Generators",
        }
    }

    /// Section names in the order the browser lists them.
    pub fn sections(self) -> &'static [&'static str] {
        match self {
            Group::VideoEffects => &["Blur", "Sharpen", "Stylize", "Glitch and Retro", "Light", "Motion", "Distort", "Keying", "Stabilize"],
            Group::Color => &["Correction", "Looks", "Secondary"],
            Group::AudioEffects => &["EQ and Filters", "Dynamics", "Repair", "Voice", "Modulation", "Space", "Character", "Utility", "AI (Helper)"],
            Group::VideoTransitions => &["Dissolve", "Wipe", "Motion", "Light and Glitch"],
            Group::AudioTransitions => &["Crossfade"],
            Group::Generators => &["Solid and Gradient", "Pattern", "Texture", "Test"],
        }
    }
}

/// Which built-in sample a preview runs on.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Sample {
    /// The opaque sample scene (sky, sun, hills, a green-screen patch, a stripe of detail).
    Scene,
    /// The same scene's subject cut out on transparency, for effects that follow alpha.
    Cutout,
}

/// How a preview is made.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Preview {
    /// The effect on a sample, animated over item time.
    Effect(Sample),
    /// The transition from the scene to its cool variant, animated over progress.
    Transition,
    /// The generator alone, animated over item time.
    Generator,
    /// No picture (audio).
    None,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Entry {
    pub group: Group,
    pub section: &'static str,
    pub preview: Preview,
    /// Transitions: the length a drop or double-click gives it, in seconds (snapped to whole
    /// frames of the sequence). From each transition's own advice in its description.
    pub default_secs: Option<f64>,
}

const fn e(group: Group, section: &'static str, preview: Preview) -> Entry {
    Entry { group, section, preview, default_secs: None }
}

const fn t(section: &'static str, secs: f64) -> Entry {
    Entry { group: Group::VideoTransitions, section, preview: Preview::Transition, default_secs: Some(secs) }
}

const SCENE: Preview = Preview::Effect(Sample::Scene);
const CUTOUT: Preview = Preview::Effect(Sample::Cutout);

/// The browser entry for a registry id. None for intrinsic effects (transform, opacity, volume,
/// pan live on every item, not in the browser) and for ids nobody listed yet.
pub fn entry(id: &str) -> Option<Entry> {
    use Group::*;
    let x = match id {
        // Video effects (razor-fx).
        "razor.blur.gaussian" | "razor.blur.box" | "razor.blur.directional" | "razor.blur.radial" => e(VideoEffects, "Blur", SCENE),
        "razor.sharpen.sharpen" | "razor.sharpen.unsharp_mask" => e(VideoEffects, "Sharpen", SCENE),
        "razor.stylize.glow" | "razor.stylize.grain" | "razor.stylize.mosaic" | "razor.stylize.posterize" | "razor.stylize.invert" => e(VideoEffects, "Stylize", SCENE),
        "razor.stylize.drop_shadow" => e(VideoEffects, "Stylize", CUTOUT),
        "razor.distort.transform" | "razor.distort.mirror" | "razor.distort.lens" => e(VideoEffects, "Distort", SCENE),
        "razor.key.chroma" | "razor.key.luma" => e(VideoEffects, "Keying", SCENE),
        "razor.distort.stabilize" => e(VideoEffects, "Stabilize", SCENE),
        // Video effects (razor-fx-extra, the reels pack).
        "razor.extra.tilt_shift" => e(VideoEffects, "Blur", SCENE),
        "razor.extra.halftone" | "razor.extra.letterbox" => e(VideoEffects, "Stylize", SCENE),
        "razor.extra.edge_glow" => e(VideoEffects, "Stylize", CUTOUT),
        "razor.extra.rgb_split" | "razor.extra.glitch" | "razor.extra.vhs" | "razor.extra.pixel_sort" => e(VideoEffects, "Glitch and Retro", SCENE),
        "razor.extra.light_leak" | "razor.extra.lens_flare" | "razor.extra.flash" | "razor.extra.strobe" => e(VideoEffects, "Light", SCENE),
        "razor.extra.camera_shake" | "razor.extra.zoom_punch" | "razor.extra.speed_lines" => e(VideoEffects, "Motion", SCENE),
        // Color (razor-color, plus the pack's duotone).
        "razor.color.basic" | "razor.color.wheels" | "razor.color.curves" | "razor.color.hue_curves" | "razor.color.match" | "razor.color.auto" => e(Color, "Correction", SCENE),
        "razor.color.lut" | "razor.color.creative" | "razor.color.vignette" | "razor.color.bw" | "razor.color.tint" | "razor.extra.duotone" => e(Color, "Looks", SCENE),
        "razor.color.qualifier" => e(Color, "Secondary", SCENE),
        // Video transitions.
        "razor.transition.cross_dissolve" | "razor.transition.dip_to_black" | "razor.transition.dip_to_white" | "razor.transition.additive_dissolve" | "razor.transition.film_dissolve" | "razor.transition.luma_fade" => t("Dissolve", 1.0),
        "razor.transition.wipe" | "razor.transition.clock_wipe" | "razor.transition.iris_round" | "razor.transition.iris_box" => t("Wipe", 1.0),
        "razor.extra_transition.shape_wipe" | "razor.extra_transition.doors" => t("Wipe", 0.7),
        "razor.extra_transition.ink" => t("Wipe", 0.8),
        "razor.transition.push" | "razor.transition.slide" => t("Motion", 0.7),
        "razor.transition.zoom" => t("Motion", 0.5),
        "razor.transition.whip" | "razor.extra_transition.whip_pan" => t("Motion", 0.3),
        "razor.extra_transition.zoom_punch" => t("Motion", 0.4),
        "razor.extra_transition.spin" => t("Motion", 0.4),
        "razor.extra_transition.slide_bounce" => t("Motion", 0.5),
        "razor.extra_transition.flip" => t("Motion", 0.7),
        "razor.extra_transition.glitch" => t("Light and Glitch", 0.3),
        "razor.extra_transition.flash" => t("Light and Glitch", 0.15),
        "razor.extra_transition.light_leak" => t("Light and Glitch", 0.8),
        // Audio transitions.
        "razor.transition.audio_crossfade" | "razor.transition.audio_constant_gain" | "razor.transition.audio_exponential" => {
            Entry { group: AudioTransitions, section: "Crossfade", preview: Preview::None, default_secs: Some(0.5) }
        }
        // Generators.
        "razor.gen.solid" | "razor.gen.linear_gradient" | "razor.gen.radial_gradient" | "razor.extra_gen.gradient" => e(Generators, "Solid and Gradient", Preview::Generator),
        "razor.gen.checkerboard" | "razor.extra_gen.grid" => e(Generators, "Pattern", Preview::Generator),
        "razor.gen.noise" | "razor.extra_gen.grain" | "razor.extra_gen.bokeh" => e(Generators, "Texture", Preview::Generator),
        "razor.gen.bars" | "razor.gen.countdown" => e(Generators, "Test", Preview::Generator),
        // Audio effects.
        "razor.audio.eq" | "razor.audio.tone" | "razor.audio.low_shelf" | "razor.audio.high_shelf" | "razor.audio.notch" | "razor.audio.telephone" => e(AudioEffects, "EQ and Filters", Preview::None),
        "razor.audio.compressor" | "razor.audio.limiter" | "razor.audio.gate" | "razor.audio.multiband" | "razor.audio.transient_shaper" | "razor.audio.sidechain_duck" => {
            e(AudioEffects, "Dynamics", Preview::None)
        }
        "razor.audio.denoise" | "razor.audio.deesser" | "razor.audio.hum" | "razor.audio.room_tone" => e(AudioEffects, "Repair", Preview::None),
        "razor.audio.vocal_enhancer" | "razor.audio.pitch_shift" => e(AudioEffects, "Voice", Preview::None),
        "razor.audio.chorus" | "razor.audio.flanger" | "razor.audio.phaser" => e(AudioEffects, "Modulation", Preview::None),
        "razor.audio.reverb" | "razor.audio.delay" | "razor.audio.stereo_width" => e(AudioEffects, "Space", Preview::None),
        "razor.audio.saturation" | "razor.audio.bitcrusher" => e(AudioEffects, "Character", Preview::None),
        "razor.audio.gain" | "razor.audio.channels" | "razor.audio.mono" | "razor.audio.loudness_match" => e(AudioEffects, "Utility", Preview::None),
        "razor.audio.enhance_speech" | "razor.audio.isolate_voice" => e(AudioEffects, "AI (Helper)", Preview::None),
        _ => return None,
    };
    Some(x)
}

/// True for registry entries the browser lists (everything but the intrinsic effects).
pub fn listed(d: &EffectDescriptor) -> bool {
    d.category != Category::Intrinsic
}

/// Length a transition gets when it's dropped: its catalog default, whole frames, at least one.
pub fn transition_length(id: &str, rate: razor_core::Rate) -> razor_core::Time {
    let secs = entry(id).and_then(|e| e.default_secs).unwrap_or(1.0);
    let fps = rate.fps().max(1.0);
    let frames = (secs * fps).round().max(1.0) as i64;
    razor_core::Time::from_frames(frames, rate)
}

/// Item-time span a preview animates over, and how many frames it has.
pub const PREVIEW_FRAMES: u32 = 8;
pub const PREVIEW_SPAN_SECS: f64 = 2.0;
/// Preview size in pixels (16:9).
pub const PREVIEW_W: u32 = 160;
pub const PREVIEW_H: u32 = 90;

/// Parameter values a preview uses instead of the defaults, so a small, short preview shows
/// what the effect does (a pulse every half second instead of once, a look picked, the matte
/// shown). Applied on top of `EffectDescriptor::defaults`.
pub fn preview_params(id: &str) -> Vec<(&'static str, Value)> {
    match id {
        // Pixel sizes tuned for 1920 wide look tiny on a 160 px preview.
        "razor.blur.gaussian" => vec![("radius", Value::Float(80.0))],
        "razor.blur.directional" => vec![("length", Value::Float(140.0))],
        "razor.sharpen.unsharp_mask" => vec![("amount", Value::Float(300.0)), ("radius", Value::Float(8.0))],
        "razor.stylize.drop_shadow" => vec![("distance", Value::Float(60.0)), ("softness", Value::Float(30.0)), ("opacity", Value::Float(85.0))],
        "razor.extra.halftone" => vec![("size", Value::Float(48.0))],
        "razor.extra.rgb_split" => vec![("amount", Value::Float(40.0))],
        // The sample has few dark areas.
        "razor.key.luma" => vec![("threshold", Value::Float(45.0))],
        // Neutral at their defaults.
        "razor.color.vignette" => vec![("amount", Value::Float(-70.0))],
        "razor.color.tint" => vec![("map_black", Value::Color(Rgba::rgb(0.10, 0.05, 0.30))), ("map_white", Value::Color(Rgba::rgb(1.0, 0.86, 0.55)))],
        // Black at their defaults, which reads as a missing preview.
        "razor.gen.solid" => vec![("color", Value::Color(Rgba::rgb(0.24, 0.44, 0.66)))],
        "razor.gen.linear_gradient" => vec![("start_color", Value::Color(Rgba::rgb(0.30, 0.45, 0.75)))],
        "razor.gen.radial_gradient" => vec![("inner_color", Value::Color(Rgba::rgb(0.55, 0.50, 0.75)))],
        "razor.extra.zoom_punch" => vec![("bpm", Value::Float(120.0))],
        "razor.extra.flash" => vec![("times", Value::Text("0, 1".into()))],
        "razor.color.basic" => vec![("saturation", Value::Float(160.0)), ("exposure", Value::Float(0.3))],
        "razor.color.wheels" => vec![("saturation", Value::Float(35.0))],
        "razor.color.creative" => vec![("look", Value::Choice("teal_orange".into()))],
        "razor.color.qualifier" => vec![("show_matte", Value::Bool(true))],
        "razor.distort.transform" => vec![("scale", Value::Float(70.0)), ("rotation", Value::Float(-8.0))],
        _ => Vec::new(),
    }
}

/// Every registry entry the browser lists, in group, section, registry order.
pub fn browser_order() -> Vec<(&'static EffectDescriptor, Entry)> {
    let mut v: Vec<(&'static EffectDescriptor, Entry)> = registry::all().iter().filter(|d| listed(d)).filter_map(|d| entry(d.id).map(|e| (d, e))).collect();
    let rank = |e: &Entry| {
        let g = Group::ALL.iter().position(|x| *x == e.group).unwrap_or(99);
        let s = e.group.sections().iter().position(|x| *x == e.section).unwrap_or(99);
        (g, s)
    };
    v.sort_by_key(|(_, e)| rank(e));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::registry::{EffectKind, Hint};

    /// The group a registry kind belongs to by default (what `entry` must agree with).
    fn kind_group(d: &EffectDescriptor) -> Group {
        match d.kind {
            EffectKind::Video if d.category == Category::Color => Group::Color,
            EffectKind::Video => Group::VideoEffects,
            EffectKind::Audio => Group::AudioEffects,
            EffectKind::Transition => Group::VideoTransitions,
            EffectKind::AudioTransition => Group::AudioTransitions,
            EffectKind::Generator => Group::Generators,
        }
    }

    /// The registry walk: every id the app can show has a browser entry in the right group, a
    /// readable section, a preview when it's visual, and inspector metadata (labels, ranges,
    /// steps, units and defaults) the param rows can draw.
    #[test]
    fn every_registry_id_has_a_browser_entry() {
        let mut problems = Vec::new();
        for d in registry::all() {
            if !listed(d) {
                continue;
            }
            let Some(e) = entry(d.id) else {
                problems.push(format!("{}: no browser entry (add it to panels/fx_catalog.rs)", d.id));
                continue;
            };
            if e.group != kind_group(d) {
                problems.push(format!("{}: listed under {:?} but it's a {:?} {:?}", d.id, e.group, d.kind, d.category));
            }
            if !e.group.sections().contains(&e.section) {
                problems.push(format!("{}: section {:?} isn't one of {:?}'s", d.id, e.section, e.group));
            }
            let want_preview = match d.kind {
                EffectKind::Video => matches!(e.preview, Preview::Effect(_)),
                EffectKind::Transition => e.preview == Preview::Transition,
                EffectKind::Generator => e.preview == Preview::Generator,
                _ => e.preview == Preview::None,
            };
            if !want_preview {
                problems.push(format!("{}: preview {:?} doesn't fit a {:?}", d.id, e.preview, d.kind));
            }
            if matches!(d.kind, EffectKind::Transition | EffectKind::AudioTransition) {
                match e.default_secs {
                    Some(s) if s > 0.0 && s <= 3.0 => {}
                    other => problems.push(format!("{}: transition default length {other:?}", d.id)),
                }
            }
            // Readable name and a real description.
            if d.name.trim().is_empty() || d.name.contains('_') || d.name.starts_with("razor") {
                problems.push(format!("{}: unreadable name {:?}", d.id, d.name));
            }
            if d.description.len() < 15 {
                problems.push(format!("{}: description too short for the browser tooltip", d.id));
            }
            for p in &d.params {
                if let Err(why) = inspector_ok(p) {
                    problems.push(format!("{}.{}: {why}", d.id, p.name));
                }
            }
            for (name, v) in preview_params(d.id) {
                match d.param_desc(name) {
                    None => problems.push(format!("{}: preview tweaks unknown param {name}", d.id)),
                    Some(p) if std::mem::discriminant(&p.default) != std::mem::discriminant(&v) => problems.push(format!("{}.{name}: preview value has the wrong type", d.id)),
                    _ => {}
                }
            }
        }
        assert!(problems.is_empty(), "registry entries the app can't show properly:\n{}", problems.join("\n"));
    }

    /// What a param row needs to draw a control that makes sense.
    fn inspector_ok(p: &razor_core::registry::ParamDescriptor) -> Result<(), String> {
        if p.name.is_empty() || p.label.trim().is_empty() {
            return Err("needs a name and a label".into());
        }
        if p.label.contains('_') {
            return Err(format!("label {:?} isn't readable", p.label));
        }
        let ranged = |v: f64| -> Result<(), String> {
            if !(p.min < p.max) {
                return Err(format!("range {}..{} is empty", p.min, p.max));
            }
            if !(p.step > 0.0) || p.step > (p.max - p.min) {
                return Err(format!("step {} doesn't fit {}..{}", p.step, p.min, p.max));
            }
            if v < p.min || v > p.max || !v.is_finite() {
                return Err(format!("default {v} outside {}..{}", p.min, p.max));
            }
            if let Some((lo, hi)) = p.soft {
                if !(lo < hi && lo >= p.min && hi <= p.max) {
                    return Err(format!("soft range {lo}..{hi} outside {}..{}", p.min, p.max));
                }
                if v < lo || v > hi {
                    return Err(format!("default {v} outside the slider's soft range {lo}..{hi}"));
                }
            }
            Ok(())
        };
        match (&p.default, p.hint) {
            (Value::Float(v), Hint::Angle) => {
                ranged(*v)?;
                if p.unit != "deg" {
                    return Err("angle without the deg unit".into());
                }
            }
            (Value::Float(v), Hint::Percent) => {
                ranged(*v)?;
                if p.unit != "%" {
                    return Err("percent without the % unit".into());
                }
            }
            (Value::Float(v), Hint::Slider | Hint::Decibels | Hint::Time) => ranged(*v)?,
            (Value::Int(v), _) => {
                ranged(*v as f64)?;
                if p.step < 1.0 {
                    return Err("whole-number param with a fractional step".into());
                }
            }
            (Value::Bool(_), Hint::Toggle) => {}
            (Value::Choice(c), Hint::Choice) => {
                if p.choices.is_empty() || !p.choices.contains(&c.as_str()) {
                    return Err(format!("choice default {c:?} not in {:?}", p.choices));
                }
            }
            (Value::Color(c), Hint::Color) => {
                if ![c.r, c.g, c.b, c.a].iter().all(|x| (0.0..=1.0).contains(x)) {
                    return Err("color default outside 0..1".into());
                }
            }
            (Value::Vec2(v), Hint::Position) => {
                if !v.iter().all(|x| (p.min..=p.max).contains(x)) {
                    return Err("position default outside its range".into());
                }
            }
            (Value::Vec2(v), Hint::Wheel | Hint::Slider) => {
                if !(p.min < p.max) || !v.iter().all(|x| (p.min..=p.max).contains(x)) {
                    return Err(format!("vec2 default {v:?} outside {}..{}", p.min, p.max));
                }
            }
            (Value::Curve(_), Hint::Curve) | (Value::Path(_), Hint::File) | (Value::Text(_), Hint::Text) | (Value::Points(_), Hint::Points) => {}
            (v, h) => return Err(format!("hint {h:?} can't show a {v:?}")),
        }
        if matches!(p.hint, Hint::Choice | Hint::Toggle | Hint::File | Hint::Text) && p.keyframable {
            return Err("choices, toggles, files and text can't be keyframed".into());
        }
        Ok(())
    }

    #[test]
    fn browser_lists_everything_once() {
        for d in registry::all() {
            if let Some(e) = entry(d.id) {
                assert!(listed(d), "{} is intrinsic but has a browser entry", d.id);
                assert_eq!(e.group, kind_group(d), "{}", d.id);
            }
        }
        let n = browser_order().len();
        assert_eq!(n, registry::all().iter().filter(|d| listed(d)).count());
    }

    #[test]
    fn transition_lengths_snap_to_frames() {
        let r = razor_core::Rate::FPS_30;
        assert_eq!(transition_length("razor.transition.cross_dissolve", r), razor_core::Time::from_frames(30, r));
        assert_eq!(transition_length("razor.extra_transition.whip_pan", r), razor_core::Time::from_frames(9, r));
        assert_eq!(transition_length("razor.extra_transition.flash", r), razor_core::Time::from_frames(5, r));
        assert_eq!(transition_length("razor.transition.audio_crossfade", r), razor_core::Time::from_frames(15, r));
    }
}
