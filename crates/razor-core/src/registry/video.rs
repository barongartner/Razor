//! Video effects: blur, sharpen, stylize, distort, keying, stabilize.
//! Owned by the fx agent. Every id here is implemented in razor-fx (`razor_fx::passes`).
//!
//! Pixel-sized parameters are pixels at full sequence resolution; previews scale them.

use super::*;
use crate::value::{Rgba, Value};

fn int(name: &'static str, label: &'static str, default: i64, min: f64, max: f64) -> ParamDescriptor {
    ParamDescriptor { default: Value::Int(default), step: 1.0, ..ParamDescriptor::float(name, label, default as f64, min, max) }
}

fn px(name: &'static str, label: &'static str, default: f64, max: f64, soft_max: f64) -> ParamDescriptor {
    ParamDescriptor::float(name, label, default, 0.0, max).soft(0.0, soft_max).unit("px").step(0.5)
}

const DIRECTIONS: &[&str] = &["both", "horizontal", "vertical"];

pub fn descriptors() -> Vec<EffectDescriptor> {
    vec![
        EffectDescriptor::new(
            "razor.blur.gaussian",
            "Gaussian Blur",
            EffectKind::Video,
            Category::Blur,
            "Smooth, even blur done in linear light, fast at any radius. Use it for a blurred background behind vertical footage, to defocus, or to hide something with a mask.",
        )
        .param(px("radius", "Blurriness", 10.0, 500.0, 100.0).help("How far the blur spreads, in pixels at full resolution."))
        .param(ParamDescriptor::choice("direction", "Direction", DIRECTIONS, "both").help("Blur both ways, or only left-right or up-down."))
        .param(ParamDescriptor::toggle("repeat_edges", "Repeat Edge Pixels", true).help("On: edges stay solid. Off: the picture fades out at the frame edge.")),
        EffectDescriptor::new(
            "razor.blur.box",
            "Fast Box Blur",
            EffectKind::Video,
            Category::Blur,
            "Box-shaped blur. One iteration gives square, hard-edged bokeh; three or more look like a Gaussian. Use Gaussian Blur unless you want that boxy look.",
        )
        .param(px("radius", "Blur Radius", 10.0, 500.0, 100.0).help("Half-width of the box, in pixels."))
        .param(int("iterations", "Iterations", 3, 1.0, 5.0).fixed().help("How many times the box runs; more is smoother."))
        .param(ParamDescriptor::choice("direction", "Direction", DIRECTIONS, "both"))
        .param(ParamDescriptor::toggle("repeat_edges", "Repeat Edge Pixels", true)),
        EffectDescriptor::new(
            "razor.blur.directional",
            "Directional Blur",
            EffectKind::Video,
            Category::Blur,
            "Motion-blur streaks along one direction, centered on each pixel. Use it to fake speed on a moving title or a fast pan.",
        )
        .param(ParamDescriptor::angle("angle", "Direction", 0.0).help("Streak direction; 0 is horizontal, 90 is vertical."))
        .param(px("length", "Blur Length", 30.0, 2000.0, 300.0).help("Total streak length in pixels.")),
        EffectDescriptor::new(
            "razor.blur.radial",
            "Radial Blur",
            EffectKind::Video,
            Category::Blur,
            "Zoom blur (streaks toward a center, like a fast push-in) or spin blur (circular smear around the center). Good for impact frames and energetic intros.",
        )
        .param(ParamDescriptor::choice("type", "Type", &["zoom", "spin"], "zoom"))
        .param(ParamDescriptor::float("amount", "Amount", 20.0, 0.0, 360.0).soft(0.0, 100.0).help("Zoom: percent of the distance to the center the streaks reach (20 is strong). Spin: degrees of rotation smear."))
        .param(ParamDescriptor::position("center", "Center", [0.5, 0.5])),
        EffectDescriptor::new(
            "razor.sharpen.sharpen",
            "Sharpen",
            EffectKind::Video,
            Category::Sharpen,
            "Quick one-pixel sharpen. Use a little (20 to 60) on soft phone footage; too much gives halos and grain.",
        )
        .param(ParamDescriptor::percent("amount", "Sharpen Amount", 50.0, 0.0, 500.0).soft(0.0, 200.0)),
        EffectDescriptor::new(
            "razor.sharpen.unsharp_mask",
            "Unsharp Mask",
            EffectKind::Video,
            Category::Sharpen,
            "Controlled sharpening: boosts edges wider than the radius, and the threshold leaves flat areas (skin, sky) alone. Better than Sharpen for faces.",
        )
        .param(ParamDescriptor::percent("amount", "Amount", 80.0, 0.0, 500.0).soft(0.0, 300.0))
        .param(px("radius", "Radius", 2.0, 100.0, 20.0).help("Width of the edges that get sharpened, in pixels."))
        .param(ParamDescriptor::percent("threshold", "Threshold", 0.0, 0.0, 100.0).soft(0.0, 20.0).help("Contrast below this is left alone, so noise doesn't get sharpened.")),
        EffectDescriptor::new(
            "razor.stylize.glow",
            "Glow",
            EffectKind::Video,
            Category::Stylize,
            "Bright parts bleed soft light around them, in linear light like a real lens. Good on neon, lights, titles and dreamy looks.",
        )
        .param(ParamDescriptor::percent("threshold", "Threshold", 60.0, 0.0, 100.0).help("Only areas brighter than this glow."))
        .param(px("radius", "Radius", 40.0, 1000.0, 200.0).help("How far the glow spreads, in pixels."))
        .param(ParamDescriptor::percent("intensity", "Intensity", 100.0, 0.0, 1000.0).soft(0.0, 400.0))
        .param(ParamDescriptor::color("color", "Tint", Rgba::WHITE).help("Multiplies the glow; white keeps the original colors.")),
        EffectDescriptor::new(
            "razor.stylize.drop_shadow",
            "Drop Shadow",
            EffectKind::Video,
            Category::Stylize,
            "Soft shadow behind the item's shape (uses its transparency), so titles, cutouts and logos lift off the background.",
        )
        .param(ParamDescriptor::color("color", "Shadow Color", Rgba::BLACK))
        .param(ParamDescriptor::percent("opacity", "Opacity", 50.0, 0.0, 100.0))
        .param(ParamDescriptor::angle("direction", "Direction", 135.0).help("Where the shadow falls: 0 is up, 90 right, 135 down-right, 180 down."))
        .param(px("distance", "Distance", 12.0, 2000.0, 100.0))
        .param(px("softness", "Softness", 15.0, 1000.0, 100.0))
        .param(ParamDescriptor::toggle("shadow_only", "Shadow Only", false)),
        EffectDescriptor::new(
            "razor.stylize.grain",
            "Film Grain",
            EffectKind::Video,
            Category::Stylize,
            "Animated film grain, strongest in the midtones. Adds texture to flat digital footage and hides banding; 10 to 30 is subtle.",
        )
        .param(ParamDescriptor::percent("amount", "Amount", 25.0, 0.0, 100.0))
        .param(ParamDescriptor::float("size", "Grain Size", 1.5, 0.1, 20.0).soft(0.5, 6.0).unit("px").step(0.1))
        .param(ParamDescriptor::percent("color", "Color", 0.0, 0.0, 100.0).help("0 is monochrome grain, 100 is fully colored noise."))
        .param(ParamDescriptor::toggle("animate", "Animate", true).help("New grain every frame; off freezes it."))
        .param(int("seed", "Seed", 0, 0.0, 100000.0).fixed()),
        EffectDescriptor::new(
            "razor.stylize.mosaic",
            "Mosaic",
            EffectKind::Video,
            Category::Stylize,
            "Pixelates into square blocks. Use with a mask to censor faces, plates or screens.",
        )
        .param(px("size", "Block Size", 40.0, 2000.0, 200.0))
        .param(ParamDescriptor::toggle("sharp_colors", "Sharp Colors", true).help("On: each block takes the color at its center. Off: the block's average.")),
        EffectDescriptor::new(
            "razor.stylize.posterize",
            "Posterize",
            EffectKind::Video,
            Category::Stylize,
            "Cuts each color channel down to a few levels for a flat, poster-print look.",
        )
        .param(int("levels", "Levels", 6, 2.0, 64.0).soft(2.0, 16.0)),
        EffectDescriptor::new(
            "razor.stylize.invert",
            "Invert",
            EffectKind::Video,
            Category::Stylize,
            "Negative image: inverts the colors, one channel, brightness only (luma keeps the hues) or the alpha.",
        )
        .param(ParamDescriptor::choice("channel", "Channel", &["rgb", "red", "green", "blue", "luma", "alpha"], "rgb"))
        .param(ParamDescriptor::percent("mix", "Blend With Original", 100.0, 0.0, 100.0).help("100 is fully inverted.")),
        EffectDescriptor::new(
            "razor.distort.transform",
            "Transform",
            EffectKind::Video,
            Category::Distort,
            "The same position, scale, rotation, crop and flip as an item's built-in Transform, as a stackable effect. Put it on an adjustment layer to move, zoom or shake everything below at once.",
        )
        .param(ParamDescriptor::choice("fit", "Fit", &["fit", "fill", "stretch", "none"], "fit").help("Kept for parity with the built-in Transform; the input is already frame-sized here, so it changes nothing."))
        .param(ParamDescriptor::position("position", "Position", [0.5, 0.5]).help("Where the anchor lands, normalized; 0.5, 0.5 is the middle."))
        .param(ParamDescriptor::percent("scale", "Scale", 100.0, 0.0, 10000.0).soft(0.0, 400.0))
        .param(ParamDescriptor::percent("scale_x", "Scale Width", 100.0, 0.0, 10000.0).soft(0.0, 400.0))
        .param(ParamDescriptor::percent("scale_y", "Scale Height", 100.0, 0.0, 10000.0).soft(0.0, 400.0))
        .param(ParamDescriptor::angle("rotation", "Rotation", 0.0).help("Clockwise degrees."))
        .param(ParamDescriptor::vec2("anchor", "Anchor Point", [0.5, 0.5], -10.0, 10.0).help("Pivot inside the picture, normalized; 0.5, 0.5 is its center."))
        .param(ParamDescriptor::percent("crop_left", "Crop Left", 0.0, 0.0, 100.0))
        .param(ParamDescriptor::percent("crop_top", "Crop Top", 0.0, 0.0, 100.0))
        .param(ParamDescriptor::percent("crop_right", "Crop Right", 0.0, 0.0, 100.0))
        .param(ParamDescriptor::percent("crop_bottom", "Crop Bottom", 0.0, 0.0, 100.0))
        .param(ParamDescriptor::toggle("flip_h", "Flip Horizontal", false))
        .param(ParamDescriptor::toggle("flip_v", "Flip Vertical", false)),
        EffectDescriptor::new(
            "razor.distort.mirror",
            "Mirror",
            EffectKind::Video,
            Category::Distort,
            "Reflects one side of the picture onto the other across a line through the center. Angle 0 copies the left half onto the right.",
        )
        .param(ParamDescriptor::position("center", "Reflection Center", [0.5, 0.5]))
        .param(ParamDescriptor::angle("angle", "Reflection Angle", 0.0).help("0 mirrors left onto right, 90 top onto bottom, 180 right onto left.")),
        EffectDescriptor::new(
            "razor.distort.lens",
            "Lens Distortion",
            EffectKind::Video,
            Category::Distort,
            "Barrel (fisheye bulge, positive) or pincushion (negative) distortion. Positive values with Fill on give a GoPro-style look; small negative values undo a wide-angle bulge.",
        )
        .param(ParamDescriptor::float("curvature", "Curvature", 30.0, -100.0, 100.0).step(1.0))
        .param(ParamDescriptor::position("center", "Center", [0.5, 0.5]))
        .param(ParamDescriptor::toggle("fill", "Fill Frame", false).help("Zoom in so barrel distortion leaves no empty corners.")),
        EffectDescriptor::new(
            "razor.key.chroma",
            "Chroma Key",
            EffectKind::Video,
            Category::Keying,
            "Removes a green or blue screen. Set Key Color to the screen (an eyedropper sample works best), raise Tolerance until the screen is gone, then use Softness for edges and Spill to clean the green fringe. Turn on View Matte to check the cutout.",
        )
        .param(ParamDescriptor::color("key_color", "Key Color", Rgba::rgb(0.0, 177.0 / 255.0, 64.0 / 255.0)))
        .param(ParamDescriptor::percent("tolerance", "Tolerance", 35.0, 0.0, 100.0).help("How far from the key color still gets removed."))
        .param(ParamDescriptor::percent("softness", "Edge Softness", 15.0, 0.0, 100.0).help("Width of the fade between keyed and kept."))
        .param(ParamDescriptor::percent("spill", "Spill Suppression", 50.0, 0.0, 100.0).help("Pulls the screen's color cast out of hair and edges."))
        .param(ParamDescriptor::float("choke", "Choke", 0.0, -50.0, 50.0).soft(-10.0, 10.0).unit("px").step(1.0).help("Positive shrinks the matte (eats fringes), negative grows it."))
        .param(ParamDescriptor::toggle("view_matte", "View Matte", false).help("Show the matte in black and white: white is kept.")),
        EffectDescriptor::new(
            "razor.key.luma",
            "Luma Key",
            EffectKind::Video,
            Category::Keying,
            "Makes dark areas transparent (or bright ones with Invert). Use it for overlays shot on black, like fire, smoke, light leaks or sparks.",
        )
        .param(ParamDescriptor::percent("threshold", "Threshold", 10.0, 0.0, 100.0).help("Brightness below which the picture goes transparent."))
        .param(ParamDescriptor::percent("softness", "Softness", 10.0, 0.0, 100.0))
        .param(ParamDescriptor::toggle("invert", "Invert", false).help("Key out bright areas instead of dark ones."))
        .param(ParamDescriptor::toggle("view_matte", "View Matte", false)),
        EffectDescriptor::new(
            "razor.distort.stabilize",
            "Stabilize",
            EffectKind::Video,
            Category::Stabilize,
            "Smooths shaky handheld footage. The helper analyzes the clip's camera motion first; this then moves, turns and zooms each frame onto a smoothed path. Locked mode makes it look like a tripod shot.",
        )
        .analysis()
        .param(ParamDescriptor::file("data", "Motion Data").help("Camera path written by the stabilize analysis job. Filled in automatically."))
        .param(ParamDescriptor::choice("mode", "Result", &["smooth", "locked"], "smooth").help("Smooth keeps intended pans and removes shake; Locked removes all camera motion."))
        .param(ParamDescriptor::float("smoothing", "Smoothness", 1.5, 0.0, 20.0).soft(0.0, 6.0).unit("s").fixed().help("Length of the smoothing window in seconds; longer is steadier but zooms in more."))
        .param(ParamDescriptor::percent("strength", "Strength", 100.0, 0.0, 100.0))
        .param(ParamDescriptor::toggle("auto_zoom", "Auto Zoom", true).help("Zoom in just enough to hide the moving edges, constant over the clip."))
        .param(ParamDescriptor::percent("extra_zoom", "Extra Zoom", 0.0, 0.0, 100.0).soft(0.0, 20.0)),
    ]
}
