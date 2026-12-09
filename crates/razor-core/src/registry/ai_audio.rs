//! AI audio effects rendered ahead of time on the render helper. Owned by razor-enhance, which
//! implements them: it renders the processed audio into the project cache, and the audio engine
//! reads that file in place of the decoded source and mixes it live with these params (see
//! `razor_enhance::substitute` for the exact contract). Moving a slider never re-renders; only
//! params marked "re-renders" in their help change the cached file.

use super::*;

/// `quality` choices of `razor.audio.isolate_voice`.
pub const ISOLATE_QUALITY: &[&str] = &["fast", "best"];

pub fn descriptors() -> Vec<EffectDescriptor> {
    vec![
        EffectDescriptor::new(
            "razor.audio.enhance_speech",
            "Enhance Speech",
            EffectKind::Audio,
            Category::Audio,
            "Makes dialogue sound clean and close-miked: strips background noise, hum, fans and room tone with DeepFilterNet 3, rendered on the render helper. Strength blends the cleaned voice with the original. Use on talking clips; it is not for music.",
        )
        .param(
            ParamDescriptor::percent("strength", "Strength", 80.0, 0.0, 100.0)
                .help("Mix of cleaned and original audio; 100% is fully cleaned. Keyframable, never re-renders."),
        )
        .analysis(),
        EffectDescriptor::new(
            "razor.audio.isolate_voice",
            "Isolate Voice",
            EffectKind::Audio,
            Category::Audio,
            "Splits the clip into dialogue, music and everything else with AI stem separation on the render helper, then rebalances them. Pull a voice out of music and noise, or turn the voice down to keep only the background.",
        )
        .param(ParamDescriptor::db("voice", "Voice Level", 0.0, -96.0, 12.0).soft(-40.0, 12.0).help("Gain on the dialogue stem. Keyframable, never re-renders."))
        .param(
            ParamDescriptor::db("background", "Background Level", -30.0, -96.0, 12.0)
                .soft(-60.0, 12.0)
                .help("Gain on music and everything else; -96 dB removes it. Keyframable, never re-renders."),
        )
        .param(
            ParamDescriptor::choice("quality", "Quality", ISOLATE_QUALITY, "fast")
                .help("fast: MRX dialogue/music/effects model, about 2.5x faster than real time on the helper. best: HTDemucs vocals for the voice, cleaner, about 3x slower than real time. Re-renders."),
        )
        .analysis(),
    ]
}
