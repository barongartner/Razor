//! Transitions (video and the audio crossfade). Owned by the render agent (video) and the
//! audio agent (`razor.transition.audio_*`).

use super::*;

pub fn descriptors() -> Vec<EffectDescriptor> {
    vec![
        EffectDescriptor::new("razor.transition.cross_dissolve", "Cross Dissolve", EffectKind::Transition, Category::Transition, "Fades one clip into the next."),
        EffectDescriptor::new("razor.transition.audio_crossfade", "Constant Power", EffectKind::AudioTransition, Category::Transition, "Audio crossfade that keeps loudness even through the cut."),
    ]
}
