//! Transitions. Video transitions are owned by the fx agent and implemented in razor-fx
//! (`razor_fx::transitions`); `razor.transition.audio_*` belongs to the audio agent.
//!
//! On a clip's head or tail (no clip on the other side) a video transition fades from or to
//! transparent, so whatever is on the tracks below shows through.

use super::*;

const MOTION: &[&str] = &["left", "right", "up", "down"];

fn video(id: &'static str, name: &'static str, description: &'static str) -> EffectDescriptor {
    EffectDescriptor::new(id, name, EffectKind::Transition, Category::Transition, description)
}

fn softness(default: f64) -> ParamDescriptor {
    ParamDescriptor::percent("softness", "Softness", default, 0.0, 100.0).soft(0.0, 50.0).help("Width of the soft edge, as a percent of the frame.")
}

pub fn descriptors() -> Vec<EffectDescriptor> {
    vec![
        video("razor.transition.cross_dissolve", "Cross Dissolve", "Fades one clip into the next. The default, invisible-feeling transition."),
        video("razor.transition.dip_to_black", "Dip to Black", "Fades out to black, then up into the next clip. Marks a change of scene or time; also the usual fade in from or out to black at the start or end."),
        video("razor.transition.dip_to_white", "Dip to White", "Fades out to white, then into the next clip. Reads as a flash, a memory or a bright reveal."),
        video("razor.transition.additive_dissolve", "Additive Dissolve", "Dissolve that adds the two clips together, so the middle blows out brighter. A punchier, flashier cross dissolve."),
        video("razor.transition.film_dissolve", "Film Dissolve", "Cross dissolve blended in linear light, like a film optical. Smoother than Cross Dissolve between very bright and dark shots."),
        video("razor.transition.wipe", "Wipe", "A straight edge sweeps across and reveals the next clip.")
            .param(ParamDescriptor::angle("angle", "Direction", 0.0).help("Direction the edge travels: 0 left to right, 90 top to bottom, 180 right to left."))
            .param(softness(0.0)),
        video("razor.transition.clock_wipe", "Clock Wipe", "A clock hand sweeps around and reveals the next clip.")
            .param(ParamDescriptor::position("center", "Center", [0.5, 0.5]))
            .param(ParamDescriptor::angle("start_angle", "Start Angle", 0.0).help("Where the hand starts: 0 is 12 o'clock, 90 is 3 o'clock."))
            .param(ParamDescriptor::toggle("counterclockwise", "Counterclockwise", false))
            .param(softness(0.0)),
        video("razor.transition.iris_round", "Iris Round", "The next clip opens in a growing circle.")
            .param(ParamDescriptor::position("center", "Center", [0.5, 0.5]))
            .param(softness(0.0)),
        video("razor.transition.iris_box", "Iris Box", "The next clip opens in a growing rectangle the shape of the frame.")
            .param(ParamDescriptor::position("center", "Center", [0.5, 0.5]))
            .param(softness(0.0)),
        video("razor.transition.push", "Push", "The next clip pushes the current one off screen. Direction is where the picture moves (left = the new clip comes in from the right, like a swipe).")
            .param(ParamDescriptor::choice("direction", "Direction", MOTION, "left"))
            .param(ParamDescriptor::toggle("ease", "Ease In and Out", true)),
        video("razor.transition.slide", "Slide", "The next clip slides in over the current one, which stays put. Direction is where the new clip moves.")
            .param(ParamDescriptor::choice("direction", "Direction", MOTION, "left"))
            .param(ParamDescriptor::toggle("ease", "Ease In and Out", true)),
        video("razor.transition.zoom", "Zoom", "Fast zoom with zoom blur that cuts to the next clip at full speed; mirrored edges fill the frame. In pushes into the shot, Out pulls back. Popular in reels.")
            .param(ParamDescriptor::choice("direction", "Direction", &["in", "out"], "in"))
            .param(ParamDescriptor::position("center", "Center", [0.5, 0.5]))
            .param(ParamDescriptor::percent("blur", "Blur", 100.0, 0.0, 200.0)),
        video("razor.transition.whip", "Whip", "Whip pan: a fast push with heavy motion blur, like the camera flicked to the next shot.")
            .param(ParamDescriptor::choice("direction", "Direction", MOTION, "left"))
            .param(ParamDescriptor::percent("blur", "Blur", 100.0, 0.0, 200.0)),
        video("razor.transition.luma_fade", "Luma Fade", "The next clip appears through its brightest areas first (darkest with Invert), like light burning through.")
            .param(softness(20.0))
            .param(ParamDescriptor::toggle("invert", "Invert", false).help("Reveal the darkest areas first.")),
        EffectDescriptor::new("razor.transition.audio_crossfade", "Constant Power", EffectKind::AudioTransition, Category::Transition, "Audio crossfade that keeps loudness even through the cut."),
    ]
}
