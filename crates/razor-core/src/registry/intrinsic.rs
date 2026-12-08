//! Built into every item: transform, opacity (with blend mode), volume and pan.

use super::*;

pub const BLEND_MODES: &[&str] = &[
    "normal",
    "add",
    "multiply",
    "screen",
    "overlay",
    "soft_light",
    "hard_light",
    "darken",
    "lighten",
    "difference",
    "color_dodge",
    "color_burn",
];

pub fn descriptors() -> Vec<EffectDescriptor> {
    vec![
        EffectDescriptor::new(
            "razor.transform",
            "Transform",
            EffectKind::Video,
            Category::Intrinsic,
            "Position, scale, rotation, crop and flip of the item. `fit` decides how media of a different shape fills the frame: fit letterboxes, fill crops to cover (use fill to turn wide footage into a vertical reel).",
        )
        .param(ParamDescriptor::choice("fit", "Fit", &["fit", "fill", "stretch", "none"], "fit").help("How the media is sized to the frame before scale applies."))
        .param(ParamDescriptor::position("position", "Position", [0.5, 0.5]).help("Center of the item in normalized frame coordinates; 0.5, 0.5 is the middle."))
        .param(ParamDescriptor::percent("scale", "Scale", 100.0, 0.0, 10000.0).soft(0.0, 400.0))
        .param(ParamDescriptor::percent("scale_x", "Scale Width", 100.0, 0.0, 10000.0).soft(0.0, 400.0))
        .param(ParamDescriptor::percent("scale_y", "Scale Height", 100.0, 0.0, 10000.0).soft(0.0, 400.0))
        .param(ParamDescriptor::angle("rotation", "Rotation", 0.0))
        .param(ParamDescriptor::vec2("anchor", "Anchor Point", [0.5, 0.5], -10.0, 10.0).help("Pivot inside the item, normalized; 0.5, 0.5 is its center."))
        .param(ParamDescriptor::percent("crop_left", "Crop Left", 0.0, 0.0, 100.0))
        .param(ParamDescriptor::percent("crop_top", "Crop Top", 0.0, 0.0, 100.0))
        .param(ParamDescriptor::percent("crop_right", "Crop Right", 0.0, 0.0, 100.0))
        .param(ParamDescriptor::percent("crop_bottom", "Crop Bottom", 0.0, 0.0, 100.0))
        .param(ParamDescriptor::toggle("flip_h", "Flip Horizontal", false))
        .param(ParamDescriptor::toggle("flip_v", "Flip Vertical", false)),
        EffectDescriptor::new(
            "razor.opacity",
            "Opacity",
            EffectKind::Video,
            Category::Intrinsic,
            "How see-through the item is and how it blends with the tracks below.",
        )
        .param(ParamDescriptor::percent("opacity", "Opacity", 100.0, 0.0, 100.0))
        .param(ParamDescriptor::choice("blend", "Blend Mode", BLEND_MODES, "normal")),
        EffectDescriptor::new("razor.volume", "Volume", EffectKind::Audio, Category::Intrinsic, "Clip loudness in dB. Keyframe it to duck or fade.")
            .param(ParamDescriptor::db("level", "Level", 0.0, -96.0, 15.0).soft(-40.0, 15.0)),
        EffectDescriptor::new("razor.pan", "Pan", EffectKind::Audio, Category::Intrinsic, "Left/right balance, -100 is hard left.")
            .param(ParamDescriptor::float("pan", "Pan", 0.0, -100.0, 100.0).step(1.0)),
    ]
}
