//! Video effects: blur, sharpen, stylize, distort, keying, stabilize, time.
//! Owned by the render agent. Every id here needs a matching implementation in razor-render.

use super::*;

pub fn descriptors() -> Vec<EffectDescriptor> {
    vec![
        EffectDescriptor::new("razor.blur.gaussian", "Gaussian Blur", EffectKind::Video, Category::Blur, "Soft blur of the whole picture or the masked area.")
            .param(ParamDescriptor::float("radius", "Blurriness", 10.0, 0.0, 500.0).soft(0.0, 100.0).unit("px"))
            .param(ParamDescriptor::choice("direction", "Direction", &["both", "horizontal", "vertical"], "both"))
            .param(ParamDescriptor::toggle("repeat_edges", "Repeat Edge Pixels", true)),
    ]
}
