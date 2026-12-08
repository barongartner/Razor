//! Audio effects. Owned by the audio agent. Every id here needs a matching implementation in
//! razor-audio.

use super::*;

pub fn descriptors() -> Vec<EffectDescriptor> {
    vec![
        EffectDescriptor::new("razor.audio.gain", "Gain", EffectKind::Audio, Category::Audio, "Plain gain in dB.")
            .param(ParamDescriptor::db("gain", "Gain", 0.0, -96.0, 24.0)),
    ]
}
