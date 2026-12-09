//! The reels pack: glitch, VHS, RGB split, camera shake, zoom punch, light leaks, flares,
//! duotone, halftone, pixel sort, speed lines, tilt-shift, outlines, flashes and strobes, plus
//! punchy transitions and animated backgrounds. Owned by the fx-extra agent; every id here is
//! implemented in razor-fx-extra (`razor_fx_extra::passes`, `transitions`, `generators`).
//!
//! Ids: `razor.extra.*` (video effects), `razor.extra_transition.*`, `razor.extra_gen.*`.
//! Pixel-sized parameters (unit "px") are pixels at full sequence resolution; previews scale
//! them. Times in "beats" style lists are seconds from the start of the item.

use super::*;
use crate::value::{Rgba, Value};

fn fx(id: &'static str, name: &'static str, category: Category, description: &'static str) -> EffectDescriptor {
    EffectDescriptor::new(id, name, EffectKind::Video, category, description)
}

fn transition(id: &'static str, name: &'static str, description: &'static str) -> EffectDescriptor {
    EffectDescriptor::new(id, name, EffectKind::Transition, Category::Transition, description)
}

fn generator(id: &'static str, name: &'static str, description: &'static str) -> EffectDescriptor {
    EffectDescriptor::new(id, name, EffectKind::Generator, Category::Generate, description)
}

fn int(name: &'static str, label: &'static str, default: i64, min: f64, max: f64) -> ParamDescriptor {
    ParamDescriptor { default: Value::Int(default), step: 1.0, ..ParamDescriptor::float(name, label, default as f64, min, max) }
}

fn px(name: &'static str, label: &'static str, default: f64, max: f64, soft_max: f64) -> ParamDescriptor {
    ParamDescriptor::float(name, label, default, 0.0, max).soft(0.0, soft_max).unit("px").step(0.5)
}

fn seed() -> ParamDescriptor {
    int("seed", "Seed", 0, 0.0, 100000.0).fixed().help("Change it for a different random pattern; the same seed always renders the same frames.")
}

fn secs(name: &'static str, label: &'static str, default: f64, max: f64) -> ParamDescriptor {
    ParamDescriptor::float(name, label, default, 0.0, max).unit("s").step(0.01)
}

fn hz(name: &'static str, label: &'static str, default: f64, max: f64) -> ParamDescriptor {
    ParamDescriptor::float(name, label, default, 0.0, max).unit("Hz").step(0.1)
}

const MOTION: &[&str] = &["left", "right", "up", "down"];

pub fn descriptors() -> Vec<EffectDescriptor> {
    let mut v = effects();
    v.extend(transitions());
    v.extend(generators());
    v
}

fn effects() -> Vec<EffectDescriptor> {
    vec![
        fx(
            "razor.extra.rgb_split",
            "RGB Split",
            Category::Stylize,
            "Chromatic aberration: pulls the red and blue channels apart so edges get colored fringes. Radial mode grows toward the frame edges like a cheap lens; Linear shifts the whole picture one way. Small amounts (4 to 10 px) add a modern lens feel; big amounts with Jitter sell an impact or a bass hit.",
        )
        .param(px("amount", "Amount", 10.0, 400.0, 60.0).help("Channel offset in pixels (at the frame corners in Radial mode)."))
        .param(ParamDescriptor::choice("mode", "Mode", &["radial", "linear"], "radial"))
        .param(ParamDescriptor::angle("angle", "Direction", 0.0).help("Linear mode: direction red moves; 0 is to the right."))
        .param(ParamDescriptor::position("center", "Center", [0.5, 0.5]).help("Radial mode: the point with no split."))
        .param(ParamDescriptor::percent("jitter", "Jitter", 0.0, 0.0, 100.0).help("Random flicker of the amount every frame; 30 to 60 feels nervous and digital.")),
        fx(
            "razor.extra.glitch",
            "Glitch",
            Category::Stylize,
            "Digital glitch: random bands and blocks of the picture jump sideways, channels tear into red and cyan, some blocks posterize. Re-randomizes several times a second. Put it on 2 to 8 frames at a cut or a beat drop; on a long stretch keep Amount low.",
        )
        .param(ParamDescriptor::percent("amount", "Amount", 60.0, 0.0, 100.0).help("How much of the frame glitches and how far it moves."))
        .param(px("block_size", "Block Size", 64.0, 1000.0, 300.0).help("Height of the displaced bands and blocks."))
        .param(px("tear", "Channel Tear", 24.0, 400.0, 100.0).help("How far red and blue tear apart in glitched bands."))
        .param(hz("speed", "Changes per Second", 12.0, 60.0).help("How often the glitch pattern changes; 0 freezes it."))
        .param(seed()),
        fx(
            "razor.extra.vhs",
            "VHS",
            Category::Stylize,
            "Worn VHS tape: wobbly lines, a rolling tracking band, color bleeding to the right, tape noise and lifted blacks. Use for throwback edits, intros, or a flashback section.",
        )
        .param(ParamDescriptor::percent("amount", "Amount", 100.0, 0.0, 100.0).help("Overall strength; 0 is the clean picture."))
        .param(ParamDescriptor::percent("tracking", "Tracking Errors", 40.0, 0.0, 100.0).help("Strength of the rolling distorted band and line tearing."))
        .param(px("bleed", "Color Bleed", 8.0, 100.0, 30.0).help("How far color smears to the right of edges."))
        .param(ParamDescriptor::percent("noise", "Noise", 35.0, 0.0, 100.0))
        .param(px("jitter", "Line Jitter", 2.0, 40.0, 10.0).help("Sideways wobble of each line."))
        .param(seed()),
        fx(
            "razor.extra.camera_shake",
            "Camera Shake",
            Category::Distort,
            "Procedural handheld shake with no keyframes: smooth random drift and rotation, with motion blur, zoomed in just enough to hide the edges. Low intensity (5 to 15 px, 1 to 2 Hz) feels handheld; high (40+ px, 6+ Hz) sells a hit, an explosion or a bass drop. Keyframe Intensity for a shake that hits and settles.",
        )
        .param(px("intensity", "Intensity", 14.0, 500.0, 100.0).help("How far the picture moves, in pixels."))
        .param(ParamDescriptor::float("rotation", "Rotation", 0.8, 0.0, 45.0).soft(0.0, 10.0).unit("deg").help("Most the picture tilts, in degrees."))
        .param(hz("frequency", "Frequency", 2.0, 30.0).help("How fast it shakes: 1 to 3 handheld, 6 to 12 violent."))
        .param(ParamDescriptor::percent("motion_blur", "Motion Blur", 50.0, 0.0, 100.0).help("Blur along the shake movement."))
        .param(ParamDescriptor::choice("edges", "Edges", &["zoom", "mirror"], "zoom").help("zoom: scale up just enough to hide the frame edges. mirror: keep the scale and mirror the picture into the gaps."))
        .param(seed()),
        fx(
            "razor.extra.zoom_punch",
            "Zoom Punch",
            Category::Distort,
            "Quick scale pulse on each beat: the picture jumps bigger with a zoom blur and eases back. List the beat times (seconds from the start of the clip), or set BPM for a steady pulse. The go-to effect for cutting a reel to music.",
        )
        .param(ParamDescriptor::text("beats", "Beat Times", "0").help("Seconds from the clip start, separated by commas, e.g. \"0, 0.48, 0.96\". With BPM set, the first time is where the pulse starts."))
        .param(ParamDescriptor::float("bpm", "BPM", 0.0, 0.0, 400.0).soft(0.0, 200.0).unit("BPM").step(0.1).fixed().help("0 uses only the Beat Times list; above 0 pulses on every beat at this tempo."))
        .param(ParamDescriptor::percent("amount", "Amount", 12.0, 0.0, 100.0).soft(0.0, 40.0).help("How much bigger the picture gets on the hit."))
        .param(secs("decay", "Decay", 0.25, 5.0).help("Seconds to ease back to normal size."))
        .param(ParamDescriptor::percent("blur", "Zoom Blur", 50.0, 0.0, 200.0))
        .param(ParamDescriptor::position("center", "Center", [0.5, 0.5])),
        fx(
            "razor.extra.light_leak",
            "Light Leak",
            Category::Stylize,
            "Film light leaks: warm, slowly drifting glows of light bleeding in from the frame edges, screened over the picture. Gives footage a nostalgic, sunny, analog feel; great over slow-motion, intros and title cards.",
        )
        .param(ParamDescriptor::percent("intensity", "Intensity", 100.0, 0.0, 200.0))
        .param(ParamDescriptor::color("color_a", "Color A", Rgba::rgb(1.0, 0.42, 0.12)).help("Main leak color (deep orange by default)."))
        .param(ParamDescriptor::color("color_b", "Color B", Rgba::rgb(1.0, 0.82, 0.45)).help("Second color, used toward the hot centers."))
        .param(ParamDescriptor::percent("speed", "Speed", 100.0, 0.0, 500.0).help("How fast the leaks drift."))
        .param(ParamDescriptor::percent("size", "Size", 100.0, 20.0, 400.0).help("Scale of the light shapes."))
        .param(seed()),
        fx(
            "razor.extra.lens_flare",
            "Lens Flare",
            Category::Stylize,
            "Anamorphic lens flare: a bright core with a long horizontal streak and a line of soft ghosts through the frame center. Put it on a stadium light, the sun or a logo reveal; keyframe Position to follow a light.",
        )
        .param(ParamDescriptor::position("position", "Position", [0.72, 0.22]).help("Where the light source is, normalized frame coordinates."))
        .param(ParamDescriptor::percent("intensity", "Intensity", 100.0, 0.0, 300.0))
        .param(ParamDescriptor::color("color", "Streak Color", Rgba::rgb(0.45, 0.7, 1.0)).help("Tint of the streak; anamorphic flares are usually blue."))
        .param(ParamDescriptor::percent("streak", "Streak Length", 100.0, 0.0, 300.0).help("Length of the horizontal streak; 100 spans about the frame width."))
        .param(px("size", "Glow Size", 120.0, 2000.0, 500.0).help("Radius of the glow around the source."))
        .param(ParamDescriptor::toggle("ghosts", "Ghosts", true).help("Soft colored discs along the line through the center.")),
        fx(
            "razor.extra.letterbox",
            "Letterbox",
            Category::Stylize,
            "Cinematic bars: covers the picture outside a target aspect ratio. Bars go top and bottom when the aspect is wider than the frame, left and right when narrower. 2.39 is the classic widescreen look for a dramatic moment.",
        )
        .param(ParamDescriptor::float("aspect", "Aspect Ratio", 2.39, 0.2, 5.0).soft(0.5, 3.0).unit(":1").help("Width divided by height of the visible picture, e.g. 2.39, 1.85, 1, 0.5625."))
        .param(ParamDescriptor::color("color", "Bar Color", Rgba::BLACK))
        .param(ParamDescriptor::percent("opacity", "Opacity", 100.0, 0.0, 100.0))
        .param(px("softness", "Edge Softness", 0.0, 200.0, 40.0))
        .param(ParamDescriptor::percent("offset", "Offset", 0.0, -100.0, 100.0).help("Slides the visible window: -100 to the top (left), 100 to the bottom (right).")),
        fx(
            "razor.extra.duotone",
            "Duotone",
            Category::Color,
            "Maps the picture's brightness onto two colors, shadows to one and highlights to the other, like a poster or a Spotify cover. Great with team colors on a title or a hype section.",
        )
        .param(ParamDescriptor::color("shadow", "Shadow Color", Rgba::rgb(0.09, 0.05, 0.32)))
        .param(ParamDescriptor::color("highlight", "Highlight Color", Rgba::rgb(1.0, 0.45, 0.4)))
        .param(ParamDescriptor::percent("contrast", "Contrast", 115.0, 0.0, 300.0))
        .param(ParamDescriptor::percent("mix", "Mix", 100.0, 0.0, 100.0).help("Blend with the original colors.")),
        fx(
            "razor.extra.halftone",
            "Halftone",
            Category::Stylize,
            "Comic and print look: the picture becomes a grid of dots that grow with darkness. Mono uses one ink color on paper; Color uses angled cyan, magenta, yellow and black screens like a printed magazine.",
        )
        .param(px("size", "Dot Spacing", 12.0, 400.0, 60.0))
        .param(ParamDescriptor::angle("angle", "Angle", 45.0))
        .param(ParamDescriptor::choice("mode", "Mode", &["mono", "color"], "mono"))
        .param(ParamDescriptor::color("ink", "Ink", Rgba::rgb(0.07, 0.07, 0.1)).help("Mono mode dot color."))
        .param(ParamDescriptor::color("paper", "Paper", Rgba::rgb(0.96, 0.94, 0.88)))
        .param(ParamDescriptor::percent("mix", "Mix", 100.0, 0.0, 100.0)),
        fx(
            "razor.extra.pixel_sort",
            "Pixel Sort",
            Category::Stylize,
            "Glitch-art pixel sorting: runs of pixels whose brightness is between the thresholds smear into smooth sorted streaks, dark to bright. Default sorts bright areas downward like melting light. Use on skies, lights and close-ups for an art-glitch look.",
        )
        .param(ParamDescriptor::percent("low", "Low Threshold", 45.0, 0.0, 100.0).help("Pixels darker than this are left alone and break the streaks."))
        .param(ParamDescriptor::percent("high", "High Threshold", 100.0, 0.0, 100.0).help("Pixels brighter than this are left alone too."))
        .param(px("length", "Max Length", 300.0, 2000.0, 800.0).help("Longest streak in pixels."))
        .param(ParamDescriptor::angle("angle", "Direction", 90.0).help("Sort direction: 90 is downward, 0 is to the right."))
        .param(ParamDescriptor::toggle("reverse", "Reverse", false).help("Sort bright to dark instead.")),
        fx(
            "razor.extra.speed_lines",
            "Speed Lines",
            Category::Stylize,
            "Anime speed lines drawn over the picture: Radial streaks rush in toward a clear center (focus on a player at the moment of a shot); Linear streaks race across the frame for motion. Redraws a few times a second so the lines boil.",
        )
        .param(ParamDescriptor::choice("mode", "Mode", &["radial", "linear"], "radial"))
        .param(ParamDescriptor::position("center", "Center", [0.5, 0.5]).help("Radial: the clear focus point."))
        .param(ParamDescriptor::percent("clear", "Clear Center", 35.0, 0.0, 100.0).help("Radial: size of the line-free middle, percent of the half diagonal."))
        .param(ParamDescriptor::float("density", "Density", 70.0, 1.0, 400.0).soft(10.0, 200.0).step(1.0).help("Number of lines (radial) or lanes (linear)."))
        .param(px("thickness", "Thickness", 8.0, 100.0, 30.0))
        .param(ParamDescriptor::color("color", "Color", Rgba::WHITE))
        .param(ParamDescriptor::percent("opacity", "Opacity", 85.0, 0.0, 100.0))
        .param(ParamDescriptor::angle("angle", "Direction", 0.0).help("Linear: direction the streaks travel."))
        .param(hz("speed", "Redraws per Second", 12.0, 60.0))
        .param(seed()),
        fx(
            "razor.extra.tilt_shift",
            "Tilt-Shift",
            Category::Blur,
            "Blurs the picture away from a sharp band (or a sharp circle), with a little extra saturation: the miniature-model look on wide shots, or a vignette blur that pulls focus to the middle.",
        )
        .param(ParamDescriptor::choice("shape", "Shape", &["band", "radial"], "band").help("band: a sharp stripe (tilt-shift). radial: a sharp circle (vignette blur)."))
        .param(ParamDescriptor::position("center", "Focus Center", [0.5, 0.55]))
        .param(ParamDescriptor::angle("angle", "Band Angle", 0.0).help("Band: 0 is a horizontal stripe."))
        .param(ParamDescriptor::percent("focus", "Focus Size", 18.0, 0.0, 100.0).help("Half-height of the sharp band, or radius of the sharp circle, percent of the frame height."))
        .param(ParamDescriptor::percent("falloff", "Falloff", 30.0, 1.0, 100.0).help("Distance over which the blur ramps up, percent of the frame height."))
        .param(px("blur", "Blur", 28.0, 200.0, 80.0).help("Strongest blur, in pixels."))
        .param(ParamDescriptor::percent("saturation", "Saturation", 125.0, 0.0, 200.0).help("100 leaves colors alone; tilt-shift miniatures look best around 120 to 140.")),
        fx(
            "razor.extra.edge_glow",
            "Outline Glow",
            Category::Stylize,
            "Sticker outline and neon glow around a cutout: needs a clip with transparency (a keyed or AI-cut-out player). Draws a solid outline around the subject and a soft glow behind it. The classic hype-edit player cutout.",
        )
        .param(px("width", "Outline Width", 8.0, 100.0, 40.0).help("0 for glow only."))
        .param(ParamDescriptor::color("color", "Outline Color", Rgba::WHITE))
        .param(px("glow", "Glow Size", 40.0, 500.0, 150.0).help("0 for outline only."))
        .param(ParamDescriptor::color("glow_color", "Glow Color", Rgba::rgb(0.2, 0.75, 1.0)))
        .param(ParamDescriptor::percent("glow_intensity", "Glow Intensity", 120.0, 0.0, 400.0)),
        fx(
            "razor.extra.flash",
            "Flash",
            Category::Stylize,
            "Freeze-frame style flash: the picture blows out to white (or a color) at each listed time and decays back. Put it on a freeze frame, a cut or a beat for impact.",
        )
        .param(ParamDescriptor::text("times", "Flash Times", "0").help("Seconds from the clip start, separated by commas, e.g. \"0, 1.5\"."))
        .param(ParamDescriptor::color("color", "Color", Rgba::WHITE))
        .param(ParamDescriptor::percent("intensity", "Intensity", 100.0, 0.0, 100.0))
        .param(secs("decay", "Decay", 0.35, 5.0).help("Seconds for the flash to fade out.")),
        fx(
            "razor.extra.strobe",
            "Strobe",
            Category::Stylize,
            "Strobe light: the picture flashes to white, black, a color or its negative at a steady rate. Use for a few beats of a drop or a club section; keep it short (photosensitivity).",
        )
        .param(hz("rate", "Rate", 8.0, 30.0).help("Flashes per second; it snaps to whole frames."))
        .param(ParamDescriptor::percent("duty", "On Time", 50.0, 1.0, 99.0).help("Percent of each cycle the flash is on."))
        .param(ParamDescriptor::choice("mode", "Mode", &["white", "black", "color", "invert", "exposure"], "white"))
        .param(ParamDescriptor::color("color", "Color", Rgba::rgb(1.0, 0.1, 0.3)))
        .param(ParamDescriptor::percent("intensity", "Intensity", 80.0, 0.0, 100.0)),
    ]
}

fn transitions() -> Vec<EffectDescriptor> {
    vec![
        transition(
            "razor.extra_transition.whip_pan",
            "Whip Pan",
            "Fast camera-whip: both shots slide together with heavy directional motion blur and a sharp ease, like the camera flicked to the next shot. Best at 6 to 12 frames between two moving shots.",
        )
        .param(ParamDescriptor::choice("direction", "Direction", MOTION, "left").help("Where the picture moves; left means the new shot comes in from the right."))
        .param(ParamDescriptor::percent("blur", "Blur", 100.0, 0.0, 200.0)),
        transition(
            "razor.extra_transition.glitch",
            "Glitch",
            "Digital glitch cut: blocks of the next shot flicker in with channel tearing and displaced bands until it takes over. 6 to 10 frames on a beat.",
        )
        .param(ParamDescriptor::percent("amount", "Amount", 80.0, 0.0, 100.0))
        .param(px("block_size", "Block Size", 80.0, 1000.0, 300.0))
        .param(seed()),
        transition(
            "razor.extra_transition.zoom_punch",
            "Zoom Punch",
            "Punch zoom: the outgoing shot rushes in with zoom blur, a flash hits on the cut, and the incoming shot lands from big with a small overshoot. Out reverses it. Very common in sports reels.",
        )
        .param(ParamDescriptor::choice("direction", "Direction", &["in", "out"], "in"))
        .param(ParamDescriptor::position("center", "Center", [0.5, 0.5]))
        .param(ParamDescriptor::percent("blur", "Blur", 100.0, 0.0, 200.0))
        .param(ParamDescriptor::percent("flash", "Flash", 40.0, 0.0, 100.0)),
        transition(
            "razor.extra_transition.spin",
            "Spin",
            "The outgoing shot spins away with rotational blur and the next spins in to land straight. 8 to 15 frames; mirrored edges fill the corners.",
        )
        .param(ParamDescriptor::choice("rotation", "Rotation", &["clockwise", "counterclockwise"], "clockwise"))
        .param(ParamDescriptor::float("turns", "Turns", 0.5, 0.1, 3.0).unit("turns").step(0.05).help("Total turns across the transition."))
        .param(ParamDescriptor::position("center", "Center", [0.5, 0.5]))
        .param(ParamDescriptor::percent("blur", "Blur", 100.0, 0.0, 200.0)),
        transition(
            "razor.extra_transition.light_leak",
            "Light Leak",
            "A burst of warm film light washes over the cut and fades off the next shot. Soft and nostalgic; 15 to 30 frames.",
        )
        .param(ParamDescriptor::percent("intensity", "Intensity", 100.0, 0.0, 200.0))
        .param(ParamDescriptor::color("color_a", "Color A", Rgba::rgb(1.0, 0.42, 0.12)))
        .param(ParamDescriptor::color("color_b", "Color B", Rgba::rgb(1.0, 0.82, 0.45)))
        .param(seed()),
        transition(
            "razor.extra_transition.flash",
            "Flash",
            "Very short dip through white (or a color) that blows out the end of one shot and the start of the next. Use 2 to 6 frames on a hard beat.",
        )
        .param(ParamDescriptor::color("color", "Color", Rgba::WHITE))
        .param(ParamDescriptor::percent("peak", "Peak", 100.0, 0.0, 100.0).help("How fully the middle frame goes to the color.")),
        transition(
            "razor.extra_transition.shape_wipe",
            "Shape Wipe",
            "The next shot opens inside a growing shape: circle, diamond, star or heart, with an optional colored border. Playful reveals and intros.",
        )
        .param(ParamDescriptor::choice("shape", "Shape", &["circle", "diamond", "star", "heart"], "circle"))
        .param(ParamDescriptor::position("center", "Center", [0.5, 0.5]))
        .param(ParamDescriptor::angle("rotation", "Rotation", 0.0))
        .param(px("softness", "Softness", 2.0, 400.0, 60.0))
        .param(px("border", "Border Width", 0.0, 200.0, 40.0))
        .param(ParamDescriptor::color("border_color", "Border Color", Rgba::WHITE)),
        transition(
            "razor.extra_transition.doors",
            "Doors",
            "The outgoing shot splits down the middle and both halves slide away like doors, revealing the next shot settling in behind.",
        )
        .param(ParamDescriptor::choice("orientation", "Split", &["vertical", "horizontal"], "vertical").help("vertical: halves slide left and right. horizontal: up and down."))
        .param(ParamDescriptor::toggle("ease", "Ease In and Out", true)),
        transition(
            "razor.extra_transition.ink",
            "Ink",
            "The next shot spreads in through an organic ink-like noise matte, blooming out from the center. Artsy and soft; 15 to 30 frames.",
        )
        .param(px("scale", "Scale", 300.0, 4000.0, 1000.0).help("Size of the ink blobs."))
        .param(ParamDescriptor::percent("softness", "Softness", 15.0, 0.0, 100.0))
        .param(px("edge", "Ink Edge", 0.0, 100.0, 30.0).help("Dark rim along the spreading edge; 0 is none."))
        .param(ParamDescriptor::color("edge_color", "Edge Color", Rgba::rgb(0.02, 0.02, 0.03)))
        .param(seed()),
        transition(
            "razor.extra_transition.slide_bounce",
            "Slide Bounce",
            "The next shot slides in fast over the current one with motion blur, overshoots and settles with a springy bounce. Fun, energetic; 10 to 20 frames.",
        )
        .param(ParamDescriptor::choice("direction", "Direction", MOTION, "left").help("Where the new shot moves; left means it comes in from the right."))
        .param(ParamDescriptor::percent("bounce", "Bounce", 50.0, 0.0, 100.0))
        .param(ParamDescriptor::percent("blur", "Blur", 100.0, 0.0, 200.0)),
        transition(
            "razor.extra_transition.flip",
            "3D Flip",
            "2.5D perspective move: Cube turns the frame like the side of a rotating cube; Flip turns it over like a card to show the next shot on the back. Background shows through (black on an empty timeline).",
        )
        .param(ParamDescriptor::choice("style", "Style", &["cube", "flip"], "cube"))
        .param(ParamDescriptor::choice("direction", "Direction", MOTION, "left")),
    ]
}

fn generators() -> Vec<EffectDescriptor> {
    vec![
        generator(
            "razor.extra_gen.gradient",
            "Animated Gradient",
            "Soft, slowly flowing mesh gradient of four colors, blended perceptually. A modern background for titles, quotes, stats and end cards.",
        )
        .param(ParamDescriptor::color("color_a", "Color A", Rgba::rgb(0.12, 0.08, 0.42)))
        .param(ParamDescriptor::color("color_b", "Color B", Rgba::rgb(0.86, 0.22, 0.55)))
        .param(ParamDescriptor::color("color_c", "Color C", Rgba::rgb(1.0, 0.58, 0.25)))
        .param(ParamDescriptor::color("color_d", "Color D", Rgba::rgb(0.1, 0.55, 0.75)))
        .param(ParamDescriptor::percent("speed", "Speed", 100.0, 0.0, 500.0))
        .param(ParamDescriptor::percent("softness", "Softness", 100.0, 20.0, 300.0).help("Higher blends the colors more evenly."))
        .param(seed()),
        generator(
            "razor.extra_gen.grain",
            "Film Grain Overlay",
            "Animated film grain with dust specks, scratches and flicker. Gray mode: put the layer above footage with Overlay or Soft Light blend. Transparent mode: just stack it on top.",
        )
        .param(ParamDescriptor::choice("background", "Background", &["gray", "transparent"], "gray"))
        .param(ParamDescriptor::percent("amount", "Grain", 50.0, 0.0, 100.0))
        .param(px("size", "Grain Size", 1.5, 50.0, 6.0).step(0.1))
        .param(ParamDescriptor::percent("dust", "Dust and Scratches", 30.0, 0.0, 100.0))
        .param(ParamDescriptor::percent("flicker", "Flicker", 20.0, 0.0, 100.0))
        .param(seed()),
        generator(
            "razor.extra_gen.bokeh",
            "Bokeh",
            "Out-of-focus light circles drifting upward in three depth layers, softly twinkling. Background for titles and intros, or set Background to transparent and screen it over footage.",
        )
        .param(ParamDescriptor::color("color_a", "Color A", Rgba::rgb(1.0, 0.72, 0.35)))
        .param(ParamDescriptor::color("color_b", "Color B", Rgba::rgb(1.0, 0.35, 0.55)))
        .param(ParamDescriptor::color("background", "Background", Rgba::rgb(0.03, 0.03, 0.08)))
        .param(ParamDescriptor::toggle("transparent", "Transparent Background", false))
        .param(px("size", "Size", 90.0, 1000.0, 300.0).help("Diameter of the nearest circles."))
        .param(ParamDescriptor::percent("density", "Density", 50.0, 0.0, 100.0))
        .param(ParamDescriptor::percent("speed", "Speed", 100.0, 0.0, 500.0))
        .param(seed()),
        generator(
            "razor.extra_gen.grid",
            "Grid",
            "Clean line backgrounds: a square grid, parallel lines, a dot grid, or a retro perspective floor (synthwave), all slowly scrolling with optional glow. Behind titles, stats and app screenshots.",
        )
        .param(ParamDescriptor::choice("style", "Style", &["grid", "lines", "dots", "perspective"], "grid"))
        .param(px("spacing", "Spacing", 80.0, 2000.0, 400.0))
        .param(px("thickness", "Line Width", 2.0, 100.0, 20.0))
        .param(ParamDescriptor::color("line_color", "Line Color", Rgba::rgb(0.3, 0.85, 1.0)))
        .param(ParamDescriptor::color("background", "Background", Rgba::rgb(0.04, 0.03, 0.09)))
        .param(ParamDescriptor::percent("glow", "Glow", 50.0, 0.0, 200.0))
        .param(ParamDescriptor::angle("angle", "Angle", 0.0).help("Rotation of the grid and lines."))
        .param(ParamDescriptor::percent("speed", "Scroll Speed", 100.0, -500.0, 500.0)),
    ]
}
