//! Color: basic correction, wheels, curves, LUTs, HSL qualifier, match color.
//! Owned by the color agent. Every id here needs a matching implementation in razor-render.

use super::*;

pub fn descriptors() -> Vec<EffectDescriptor> {
    vec![
        EffectDescriptor::new("razor.color.basic", "Basic Correction", EffectKind::Video, Category::Color, "Exposure, contrast, highlights, shadows, whites, blacks, temperature, tint, saturation and vibrance, like Lumetri Basic.")
            .param(ParamDescriptor::float("exposure", "Exposure", 0.0, -5.0, 5.0).unit("stops"))
            .param(ParamDescriptor::float("contrast", "Contrast", 0.0, -100.0, 100.0))
            .param(ParamDescriptor::float("saturation", "Saturation", 100.0, 0.0, 200.0).unit("%")),
    ]
}
