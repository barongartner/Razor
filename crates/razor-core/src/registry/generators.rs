//! Generators (items that make their own picture). Owned by the render agent.

use super::*;
use crate::value::Rgba;

pub fn descriptors() -> Vec<EffectDescriptor> {
    vec![
        EffectDescriptor::new("razor.gen.solid", "Color Matte", EffectKind::Generator, Category::Generate, "A solid color filling the frame.")
            .param(ParamDescriptor::color("color", "Color", Rgba::BLACK)),
    ]
}
