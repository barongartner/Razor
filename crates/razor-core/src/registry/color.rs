//! Color: basic correction, wheels, curves, LUTs, looks, HSL qualifier, vignette, black and
//! white, tint, match color and auto color. Owned by the color agent. Every id here is
//! implemented by `razor_color::passes`.
//!
//! Conventions shared by every color tool:
//! - Sliders that read "-100..100" are centered on 0 (no change).
//! - Wheel params are a Vec2 puck position inside the unit circle. The angle follows the
//!   vectorscope: red is up and a little left (about 103 deg counterclockwise from the right),
//!   magenta upper right (50 deg), blue right (355 deg), cyan down (283 deg), green lower left
//!   (230 deg) and yellow left (175 deg). The distance from the center (0..1) is the strength.
//! - Curves are [input, output] points in 0..1 display values. Hue curves are flat lines at
//!   y = 0.5 when they do nothing; 0.5 always means "unchanged".

use super::*;
use crate::value::{Curve, Rgba};

/// Built-in looks of `razor.color.creative`, in menu order.
pub const LOOKS: &[&str] = &["none", "teal_orange", "faded_film", "warm", "cool", "mono_contrast", "bleach_bypass"];

fn flat_periodic() -> Curve {
    Curve::flat(0.5)
}

fn flat_linear() -> Curve {
    Curve { points: vec![[0.0, 0.5], [1.0, 0.5]], periodic: false }
}

fn slider(name: &'static str, label: &'static str, help: &'static str) -> ParamDescriptor {
    ParamDescriptor::float(name, label, 0.0, -100.0, 100.0).step(1.0).help(help)
}

fn wheel(name: &'static str, label: &'static str, help: &'static str) -> ParamDescriptor {
    ParamDescriptor::vec2(name, label, [0.0, 0.0], -1.0, 1.0).hint(Hint::Wheel).help(help)
}

fn stat(name: &'static str, label: &'static str, default: f64, min: f64, max: f64, help: &'static str) -> ParamDescriptor {
    ParamDescriptor::float(name, label, default, min, max).step(0.0001).fixed().help(help)
}

pub fn descriptors() -> Vec<EffectDescriptor> {
    vec![
        EffectDescriptor::new(
            "razor.color.basic",
            "Basic Correction",
            EffectKind::Video,
            Category::Color,
            "Exposure, contrast, highlights, shadows, whites, blacks, temperature, tint, saturation and vibrance, like Lumetri Basic. Start every correction here: fix white balance with temperature and tint, set exposure, then shape the tones.",
        )
        .param(ParamDescriptor::float("exposure", "Exposure", 0.0, -5.0, 5.0).unit("stops").help("Brightness in stops of light, applied in linear light like opening the lens. +1 doubles the light, -1 halves it."))
        .param(slider("contrast", "Contrast", "Spreads tones away from middle gray (positive) or pulls them toward it (negative). Middle gray stays put; positive also deepens color a little, like film."))
        .param(slider("highlights", "Highlights", "Brightens (positive) or darkens (negative) the bright areas only. Negative brings back blown skies and ice."))
        .param(slider("shadows", "Shadows", "Brightens (positive) or darkens (negative) the dark areas only. Positive opens up faces under helmets and in shade."))
        .param(slider("whites", "Whites", "Moves the white point. Positive pushes the brightest tones toward clipping, negative pulls them down."))
        .param(slider("blacks", "Blacks", "Moves the black point. Negative crushes the darkest tones to pure black, positive lifts them for a milky look."))
        .param(slider("temperature", "Temperature", "White balance on the blue/yellow axis. Positive warms (more orange), negative cools (more blue). Use it to fix indoor or rink lighting."))
        .param(slider("tint", "Tint", "White balance on the green/magenta axis. Positive adds magenta, negative adds green. Positive fixes the green cast of fluorescent lights."))
        .param(ParamDescriptor::float("saturation", "Saturation", 100.0, 0.0, 200.0).unit("%").step(1.0).help("Color intensity of every pixel. 0 is black and white, 100 unchanged, 200 doubles."))
        .param(slider("vibrance", "Vibrance", "Smart saturation: boosts muted colors more than already-saturated ones and protects skin tones. Safer than saturation for people.")),
        EffectDescriptor::new(
            "razor.color.wheels",
            "Color Wheels",
            EffectKind::Video,
            Category::Color,
            "Lift, gamma, gain and offset wheels like Resolve's primaries. Each wheel has a color puck (Vec2, angle = hue as on the vectorscope, distance = strength) and a luma slider. Lift moves the shadows, gamma the midtones, gain the highlights, offset everything.",
        )
        .param(wheel("lift", "Lift", "Color push in the shadows; white stays fixed. Puck [x, y]: angle is hue as on the vectorscope (red up-left, blue right, green down-left), distance 0..1 is strength."))
        .param(ParamDescriptor::float("lift_luma", "Lift Luma", 0.0, -1.0, 1.0).help("Raises (positive) or lowers (negative) the blacks and shadows while white stays fixed. 0.1 is a visible lift."))
        .param(wheel("gamma", "Gamma", "Color push in the midtones; black and white stay fixed. Puck [x, y]: angle is hue as on the vectorscope, distance is strength."))
        .param(ParamDescriptor::float("gamma_luma", "Gamma Luma", 0.0, -1.0, 1.0).help("Brightens (positive) or darkens (negative) the midtones without moving black or white. 0.2 is a clear change."))
        .param(wheel("gain", "Gain", "Color push in the highlights; black stays black. Puck [x, y]: angle is hue as on the vectorscope, distance is strength."))
        .param(ParamDescriptor::float("gain_luma", "Gain Luma", 0.0, -1.0, 1.0).help("Multiplies the picture: 1 doubles it, -1 halves it. Brightens or darkens the highlights most; black stays black."))
        .param(wheel("offset", "Offset", "Shifts the color of every tone equally, like changing the light's color. Puck [x, y]: angle is hue as on the vectorscope, distance 1 is about one stop of color."))
        .param(ParamDescriptor::float("offset_luma", "Offset Luma", 0.0, -4.0, 4.0).unit("stops").help("Shifts every tone up or down in stops, like exposure applied in log."))
        .param(ParamDescriptor::float("saturation", "Saturation", 100.0, 0.0, 200.0).unit("%").step(1.0).help("Master saturation after the wheels. 0 is black and white, 100 unchanged.")),
        EffectDescriptor::new(
            "razor.color.curves",
            "RGB Curves",
            EffectKind::Video,
            Category::Color,
            "Tone curves: a master curve on all channels, then red, green and blue curves. Points are [input, output] in 0..1 display values; the identity is [[0,0],[1,1]]. An S shape adds contrast, raising the middle brightens the midtones.",
        )
        .param(ParamDescriptor::curve("master", "Master", Curve::identity()).help("Applied to R, G and B together. [[0,0],[0.25,0.2],[0.75,0.8],[1,1]] is a gentle S contrast curve."))
        .param(ParamDescriptor::curve("red", "Red", Curve::identity()).help("Red channel after the master curve. Raising it adds red, lowering it adds cyan."))
        .param(ParamDescriptor::curve("green", "Green", Curve::identity()).help("Green channel after the master curve. Raising it adds green, lowering it adds magenta."))
        .param(ParamDescriptor::curve("blue", "Blue", Curve::identity()).help("Blue channel after the master curve. Raising it adds blue, lowering it adds yellow.")),
        EffectDescriptor::new(
            "razor.color.hue_curves",
            "Hue Curves",
            EffectKind::Video,
            Category::Color,
            "Hue vs saturation, hue vs hue, hue vs luma, luma vs saturation and saturation vs saturation, like Resolve's curves. Every curve is a flat line at y = 0.5 when it does nothing. Hue x positions: 0 red, 0.083 orange, 0.167 yellow, 0.333 green, 0.5 cyan, 0.667 blue, 0.833 magenta, 1 red again.",
        )
        .param(ParamDescriptor::curve("hue_sat", "Hue vs Sat", flat_periodic()).help("Saturation of each hue: y 0.5 unchanged, 0 gray, 1 double. Example: a point at [0.33, 0.2] mutes greens. Wraps around."))
        .param(ParamDescriptor::curve("hue_hue", "Hue vs Hue", flat_periodic()).help("Shifts the hue of colors at x by (y - 0.5) turns: 0.55 turns them 18 deg toward the next hue (red toward yellow). Wraps around."))
        .param(ParamDescriptor::curve("hue_luma", "Hue vs Luma", flat_periodic()).help("Brightens (y above 0.5) or darkens (below) colors of hue x, up to 1.5 stops at 0 or 1. Grays are not touched. Wraps around."))
        .param(ParamDescriptor::curve("luma_sat", "Luma vs Sat", flat_linear()).help("Saturation by brightness: x 0 is black, 1 white; y 0.5 unchanged, 0 gray. Lower the ends to clean up colored shadows and highlights."))
        .param(ParamDescriptor::curve("sat_sat", "Sat vs Sat", flat_linear()).help("Saturation by current saturation: x 0 is gray, 1 fully saturated; y 0.5 unchanged. Raise the left side to boost muted colors only.")),
        EffectDescriptor::new(
            "razor.color.lut",
            "LUT",
            EffectKind::Video,
            Category::Color,
            "Applies a .cube LUT (1D or 3D, any size) to the clip's display (Rec.709 / sRGB) values, with an intensity mix. Use for camera log conversions and downloaded looks.",
        )
        .param(ParamDescriptor::file("file", "LUT File").help("Path to a .cube file. Empty means no LUT."))
        .param(ParamDescriptor::percent("intensity", "Intensity", 100.0, 0.0, 100.0).help("How much of the LUT shows: 100 full, 50 halfway between the original and the LUT.")),
        EffectDescriptor::new(
            "razor.color.creative",
            "Creative",
            EffectKind::Video,
            Category::Color,
            "Lumetri-style Creative section: a built-in look with intensity, faded film, sharpen, vibrance, saturation and split toning (shadow and highlight tint). Looks: teal_orange (blockbuster teal shadows, orange skin), faded_film (lifted blacks, soft muted color), warm, cool, mono_contrast (punchy black and white), bleach_bypass (gritty, low saturation, high contrast).",
        )
        .param(ParamDescriptor::choice("look", "Look", LOOKS, "none").help("Built-in look applied first. none turns it off."))
        .param(ParamDescriptor::percent("intensity", "Intensity", 100.0, 0.0, 100.0).help("Strength of the look: 100 full, 0 off."))
        .param(ParamDescriptor::float("faded_film", "Faded Film", 0.0, 0.0, 100.0).step(1.0).help("Lifts the blacks and softens the shadows for a washed-out film print look. 20 to 40 is typical."))
        .param(ParamDescriptor::float("sharpen", "Sharpen", 0.0, 0.0, 100.0).step(1.0).help("Sharpens edges. 15 to 30 is subtle; high values look crunchy."))
        .param(slider("vibrance", "Vibrance", "Boosts muted colors more than saturated ones and protects skin."))
        .param(ParamDescriptor::float("saturation", "Saturation", 100.0, 0.0, 200.0).unit("%").step(1.0).help("Overall saturation after the look. 100 unchanged."))
        .param(wheel("shadow_tint", "Shadow Tint", "Color added to the shadows (split toning). Puck [x, y]: angle is hue as on the vectorscope, distance is strength; 0.3 is noticeable."))
        .param(wheel("highlight_tint", "Highlight Tint", "Color added to the highlights (split toning). Puck [x, y]: angle is hue as on the vectorscope, distance is strength."))
        .param(slider("tint_balance", "Tint Balance", "Moves the split between the shadow and highlight tints. Positive gives the highlight tint more of the picture.")),
        EffectDescriptor::new(
            "razor.color.qualifier",
            "HSL Qualifier",
            EffectKind::Video,
            Category::Color,
            "Grade just one color: select pixels by hue, saturation and luma (center, width, softness), clean up the matte, then apply a small grade (exposure, saturation, hue shift, temperature, tint) only inside the selection. Turn on show_matte to see the selection in white.",
        )
        .param(ParamDescriptor::toggle("hue_on", "Use Hue", true).help("Select by hue."))
        .param(ParamDescriptor::float("hue_center", "Hue Center", 25.0, 0.0, 360.0).unit("deg").step(1.0).help("Hue to select: 0 red, 25 orange and skin, 60 yellow, 120 green, 180 cyan, 240 blue, 300 magenta."))
        .param(ParamDescriptor::float("hue_width", "Hue Width", 40.0, 0.0, 360.0).unit("deg").step(1.0).help("Full width of the fully selected hue range."))
        .param(ParamDescriptor::float("hue_soft", "Hue Softness", 20.0, 0.0, 180.0).unit("deg").step(1.0).help("Fade-out beyond the width on each side."))
        .param(ParamDescriptor::toggle("sat_on", "Use Saturation", true).help("Select by saturation. Keeps grays out of a hue selection."))
        .param(ParamDescriptor::float("sat_center", "Sat Center", 60.0, 0.0, 100.0).unit("%").step(1.0).help("Saturation to select (0 gray, 100 fully saturated)."))
        .param(ParamDescriptor::float("sat_width", "Sat Width", 80.0, 0.0, 100.0).unit("%").step(1.0).help("Full width of the selected saturation range."))
        .param(ParamDescriptor::float("sat_soft", "Sat Softness", 10.0, 0.0, 100.0).unit("%").step(1.0).help("Fade-out beyond the width on each side."))
        .param(ParamDescriptor::toggle("luma_on", "Use Luma", true).help("Select by brightness."))
        .param(ParamDescriptor::float("luma_center", "Luma Center", 50.0, 0.0, 100.0).unit("%").step(1.0).help("Brightness to select (0 black, 100 white)."))
        .param(ParamDescriptor::float("luma_width", "Luma Width", 100.0, 0.0, 100.0).unit("%").step(1.0).help("Full width of the selected brightness range; 100 with center 50 selects all."))
        .param(ParamDescriptor::float("luma_soft", "Luma Softness", 10.0, 0.0, 100.0).unit("%").step(1.0).help("Fade-out beyond the width on each side."))
        .param(ParamDescriptor::float("matte_blur", "Matte Blur", 1.0, 0.0, 50.0).unit("px").step(0.5).help("Blurs the selection to remove noise and soften its edges."))
        .param(ParamDescriptor::float("clean_black", "Clean Black", 0.0, 0.0, 100.0).step(1.0).help("Drops weak, speckly parts of the selection (applied after the blur)."))
        .param(ParamDescriptor::float("clean_white", "Clean White", 0.0, 0.0, 100.0).step(1.0).help("Fills in nearly-selected parts so the selection is solid."))
        .param(ParamDescriptor::toggle("invert", "Invert", false).help("Grade everything except the selection."))
        .param(ParamDescriptor::toggle("show_matte", "Show Matte", false).help("Shows the selection as white on black instead of the picture."))
        .param(ParamDescriptor::float("exposure", "Exposure", 0.0, -3.0, 3.0).unit("stops").help("Brightness of the selection in stops."))
        .param(ParamDescriptor::float("saturation", "Saturation", 100.0, 0.0, 200.0).unit("%").step(1.0).help("Saturation of the selection. 0 makes it gray."))
        .param(ParamDescriptor::float("hue_shift", "Hue Shift", 0.0, -180.0, 180.0).unit("deg").step(1.0).hint(Hint::Angle).help("Rotates the selection's hue. Positive goes red toward yellow toward green."))
        .param(slider("temperature", "Temperature", "Warms (positive) or cools (negative) the selection."))
        .param(slider("tint", "Tint", "Adds magenta (positive) or green (negative) to the selection.")),
        EffectDescriptor::new(
            "razor.color.vignette",
            "Vignette",
            EffectKind::Video,
            Category::Color,
            "Darkens (negative amount) or lightens (positive) the edges of the frame to pull the eye to the center, like Lumetri's vignette.",
        )
        .param(slider("amount", "Amount", "Negative darkens the edges, positive lightens them. -30 is a classic subtle vignette."))
        .param(ParamDescriptor::float("midpoint", "Midpoint", 50.0, 0.0, 100.0).step(1.0).help("How far the vignette reaches in: low values cover more of the frame."))
        .param(slider("roundness", "Roundness", "Shape: 100 is a circle, 0 an oval matching the frame, -100 a rounded rectangle."))
        .param(ParamDescriptor::float("feather", "Feather", 50.0, 0.0, 100.0).step(1.0).help("Softness of the vignette edge. 0 is a hard edge.")),
        EffectDescriptor::new(
            "razor.color.bw",
            "Black & White",
            EffectKind::Video,
            Category::Color,
            "Converts to black and white with a channel mix, like a colored filter on black and white film. More red brightens skin and darkens blue sky; more blue does the opposite.",
        )
        .param(ParamDescriptor::percent("amount", "Amount", 100.0, 0.0, 100.0).help("100 is fully black and white, lower keeps some color."))
        .param(ParamDescriptor::float("red", "Red", 21.0, -100.0, 200.0).unit("%").step(1.0).help("How much the red channel contributes to brightness."))
        .param(ParamDescriptor::float("green", "Green", 72.0, -100.0, 200.0).unit("%").step(1.0).help("How much the green channel contributes to brightness."))
        .param(ParamDescriptor::float("blue", "Blue", 7.0, -100.0, 200.0).unit("%").step(1.0).help("How much the blue channel contributes to brightness. The defaults (21, 72, 7) are true luminance.")),
        EffectDescriptor::new(
            "razor.color.tint",
            "Tint",
            EffectKind::Video,
            Category::Color,
            "Maps the picture's brightness onto two colors: black becomes map_black, white becomes map_white (a duotone). Amount mixes it with the original.",
        )
        .param(ParamDescriptor::color("map_black", "Map Black To", Rgba::BLACK).help("Color the darkest tones become."))
        .param(ParamDescriptor::color("map_white", "Map White To", Rgba::WHITE).help("Color the brightest tones become."))
        .param(ParamDescriptor::percent("amount", "Amount", 100.0, 0.0, 100.0).help("How much of the tint shows.")),
        EffectDescriptor::new(
            "razor.color.match",
            "Match Color",
            EffectKind::Video,
            Category::Color,
            "Matches this clip's color and brightness to a reference frame by mapping the mean and spread of each Oklab (L, a, b) channel from the source stats to the reference stats. The Match Color tool fills the src_* and ref_* values from razor_color::frame_stats; edit only amount and match_luma by hand.",
        )
        .param(stat("src_l", "Source L Mean", 0.5, 0.0, 1.0, "Source frame mean lightness (Oklab L)."))
        .param(stat("src_a", "Source a Mean", 0.0, -0.5, 0.5, "Source frame mean green-red (Oklab a)."))
        .param(stat("src_b", "Source b Mean", 0.0, -0.5, 0.5, "Source frame mean blue-yellow (Oklab b)."))
        .param(stat("src_l_std", "Source L Spread", 0.2, 0.0001, 1.0, "Source frame lightness standard deviation."))
        .param(stat("src_a_std", "Source a Spread", 0.05, 0.0001, 1.0, "Source frame a standard deviation."))
        .param(stat("src_b_std", "Source b Spread", 0.05, 0.0001, 1.0, "Source frame b standard deviation."))
        .param(stat("ref_l", "Reference L Mean", 0.5, 0.0, 1.0, "Reference frame mean lightness (Oklab L)."))
        .param(stat("ref_a", "Reference a Mean", 0.0, -0.5, 0.5, "Reference frame mean green-red (Oklab a)."))
        .param(stat("ref_b", "Reference b Mean", 0.0, -0.5, 0.5, "Reference frame mean blue-yellow (Oklab b)."))
        .param(stat("ref_l_std", "Reference L Spread", 0.2, 0.0001, 1.0, "Reference frame lightness standard deviation."))
        .param(stat("ref_a_std", "Reference a Spread", 0.05, 0.0001, 1.0, "Reference frame a standard deviation."))
        .param(stat("ref_b_std", "Reference b Spread", 0.05, 0.0001, 1.0, "Reference frame b standard deviation."))
        .param(ParamDescriptor::percent("amount", "Amount", 100.0, 0.0, 100.0).help("How much of the match to apply."))
        .param(ParamDescriptor::toggle("match_luma", "Match Brightness", true).help("Also match brightness and contrast, not only color.")),
        EffectDescriptor::new(
            "razor.color.auto",
            "Auto Color",
            EffectKind::Video,
            Category::Color,
            "One-click auto white balance and levels. razor_color::auto_params fills the gains (white balance), black, white and gamma (levels) from the frame's statistics; lower amount to soften it.",
        )
        .param(ParamDescriptor::float("gain_r", "Red Gain", 1.0, 0.25, 4.0).step(0.001).help("White balance multiplier for red, in linear light."))
        .param(ParamDescriptor::float("gain_g", "Green Gain", 1.0, 0.25, 4.0).step(0.001).help("White balance multiplier for green, in linear light."))
        .param(ParamDescriptor::float("gain_b", "Blue Gain", 1.0, 0.25, 4.0).step(0.001).help("White balance multiplier for blue, in linear light."))
        .param(ParamDescriptor::float("black", "Black Level", 0.0, -0.2, 0.5).step(0.001).help("Display value that becomes pure black."))
        .param(ParamDescriptor::float("white", "White Level", 1.0, 0.3, 1.5).step(0.001).help("Display value that becomes pure white."))
        .param(ParamDescriptor::float("gamma", "Gamma", 1.0, 0.3, 3.0).step(0.001).help("Midtone gamma after levels; above 1 brightens the mids."))
        .param(ParamDescriptor::percent("amount", "Amount", 100.0, 0.0, 100.0).help("How much of the auto correction to apply.")),
    ]
}
