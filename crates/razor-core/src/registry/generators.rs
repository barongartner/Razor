//! Generators (items that make their own picture). Owned by the fx agent; implemented in
//! razor-fx (`razor_fx::generators`).

use super::*;
use crate::value::{Rgba, Value};

fn generator(id: &'static str, name: &'static str, description: &'static str) -> EffectDescriptor {
    EffectDescriptor::new(id, name, EffectKind::Generator, Category::Generate, description)
}

fn int(name: &'static str, label: &'static str, default: i64, min: f64, max: f64) -> ParamDescriptor {
    ParamDescriptor { default: Value::Int(default), step: 1.0, ..ParamDescriptor::float(name, label, default as f64, min, max) }
}

pub fn descriptors() -> Vec<EffectDescriptor> {
    vec![
        generator("razor.gen.solid", "Color Matte", "A solid color filling the frame.").param(ParamDescriptor::color("color", "Color", Rgba::BLACK)),
        generator("razor.gen.linear_gradient", "Linear Gradient", "Smooth blend between two colors along a line. Use for backgrounds behind titles or as a sky or vignette layer.")
            .param(ParamDescriptor::position("start", "Start", [0.5, 0.0]).help("Where Start Color is pure, normalized frame coordinates."))
            .param(ParamDescriptor::color("start_color", "Start Color", Rgba::rgb(0.1, 0.1, 0.12)))
            .param(ParamDescriptor::position("end", "End", [0.5, 1.0]))
            .param(ParamDescriptor::color("end_color", "End Color", Rgba::BLACK))
            .param(ParamDescriptor::toggle("linear_blend", "Blend in Linear Light", false).help("On: brighter, more physical midpoint. Off: the usual even-looking blend."))
            .param(ParamDescriptor::toggle("dither", "Dither", true).help("Tiny noise that stops the gradient banding after export.")),
        generator("razor.gen.radial_gradient", "Radial Gradient", "Blend from an inner color at the center to an outer color in a circle. Good for spotlight backgrounds.")
            .param(ParamDescriptor::position("center", "Center", [0.5, 0.5]))
            .param(ParamDescriptor::percent("radius", "Radius", 100.0, 0.0, 1000.0).soft(0.0, 200.0).help("Percent of half the frame diagonal; 100 reaches the corners from the middle."))
            .param(ParamDescriptor::color("inner_color", "Inner Color", Rgba::rgb(0.25, 0.25, 0.3)))
            .param(ParamDescriptor::color("outer_color", "Outer Color", Rgba::BLACK))
            .param(ParamDescriptor::toggle("linear_blend", "Blend in Linear Light", false))
            .param(ParamDescriptor::toggle("dither", "Dither", true)),
        generator("razor.gen.bars", "Bars", "Color bars test pattern: SMPTE 75% bars with PLUGE, or full 100% bars.")
            .param(ParamDescriptor::choice("pattern", "Pattern", &["smpte", "full"], "smpte")),
        generator("razor.gen.noise", "Noise", "Animated noise: TV static at scale 1, cloudy texture at bigger scales. Use as a texture overlay (blend mode) or a glitch background.")
            .param(ParamDescriptor::float("scale", "Scale", 1.0, 0.0, 2000.0).soft(1.0, 200.0).unit("px").step(0.5).help("Size of the noise features; 1 or less is per-pixel static."))
            .param(int("detail", "Detail", 3, 1.0, 6.0).fixed().help("Layers of finer noise on top (only above scale 1)."))
            .param(ParamDescriptor::toggle("color", "Color Noise", false))
            .param(ParamDescriptor::percent("contrast", "Contrast", 100.0, 0.0, 400.0))
            .param(ParamDescriptor::percent("brightness", "Brightness", 50.0, 0.0, 100.0))
            .param(ParamDescriptor::toggle("animate", "Animate", true))
            .param(int("seed", "Seed", 0, 0.0, 100000.0).fixed()),
        generator("razor.gen.checkerboard", "Checkerboard", "Two-color checkerboard. Use as a pattern background or to check transparency and scaling.")
            .param(ParamDescriptor::float("size", "Square Size", 60.0, 1.0, 2000.0).soft(4.0, 400.0).unit("px").step(1.0))
            .param(ParamDescriptor::color("color_a", "Color A", Rgba::WHITE))
            .param(ParamDescriptor::color("color_b", "Color B", Rgba::BLACK))
            .param(ParamDescriptor::position("center", "Anchor", [0.5, 0.5]).help("A square corner sits here.")),
        generator("razor.gen.countdown", "Countdown Leader", "Film-style countdown: a sweeping hand, rings, crosshair and a big number counting down once a second, then black.")
            .param(int("start", "Start Number", 8, 1.0, 99.0).fixed())
            .param(ParamDescriptor::color("background", "Background", Rgba::rgb(0.42, 0.42, 0.42)))
            .param(ParamDescriptor::color("sweep_color", "Sweep Color", Rgba::rgb(0.62, 0.62, 0.62)))
            .param(ParamDescriptor::color("line_color", "Line Color", Rgba::rgb(0.95, 0.95, 0.95)))
            .param(ParamDescriptor::color("number_color", "Number Color", Rgba::rgb(0.05, 0.05, 0.05))),
    ]
}
