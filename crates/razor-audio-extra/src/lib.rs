//! Extra audio effects for Razor, built on razor-audio's [`Processor`] trait so the mixer runs
//! them exactly like its own effects.
//!
//! Ids and descriptions live in `razor_core::registry` (`audio_extra.rs`,
//! [`razor_core::registry::AUDIO_EXTRA_IDS`]). [`make`] builds the processor for one of them.
//!
//! Real-time rules (same as razor-audio): `make` and `configure` may allocate; `process` never
//! allocates, locks or blocks. `tests/alloc.rs` checks that for every effect.
//!
//! # Hooking into the mixer
//!
//! razor-audio can't depend on this crate (this crate depends on it), so the mixer needs two
//! small hooks, which [`install`] fills in (razor-runtime and razor-cli call it at startup):
//!
//! 1. **Effect factory fallback.** Where `FxChain::build` calls `effects::make(...)` and gets
//!    `None`, try `razor_audio_extra::make(kind, rate, channels, MAX_BLOCK)` next. In razor-audio
//!    that is a settable `fn` pointer (for example a `OnceLock<fn(&str, f64, usize, usize) ->
//!    Option<Box<dyn Processor>>>` in `effects`), and razor-engine sets it to
//!    `razor_audio_extra::make` before building the first mixer.
//! 2. **Sidechain levels.** After each track's effects, fader and pan (where `BlockLevel::measure`
//!    runs), publish the block's RMS: `sidechain::global().publish(track.id.0, rms,
//!    block_start_sample)` with `rms = sqrt((sum_sq[0] + sum_sq[1]) / (2 * frames))`, and 0 for a
//!    muted track. That is a handful of atomic stores, no locks. Ducked tracks read it in the same
//!    or the next block (at most one block of lag; render source tracks first to remove it). An
//!    offline export mixer running next to playback should use its own [`sidechain::SidechainBus`]
//!    and build its ducking processors with [`make_with_bus`], so the two never mix levels.
//!
//! Also: razor-audio's `every_registered_audio_effect_is_implemented` test must skip the ids in
//! `razor_core::registry::AUDIO_EXTRA_IDS`; this crate's tests cover them.
//!
//! # Offline helpers
//!
//! - [`loudness::analyze`] / [`loudness::LoudnessAnalyzer`]: integrated LUFS and true peak of a
//!   clip, and the gain that reaches a target (write it to `razor.audio.loudness_match`).
//! - [`roomtone::analyze_room_tone`]: the spectrum of a stretch of room noise as a profile
//!   string for `razor.audio.room_tone`; [`roomtone::render_room_tone`] renders it offline.

pub mod bitcrush;
pub mod loudness;
pub mod modulation;
pub mod multiband;
pub mod pitch;
pub mod roomtone;
pub mod saturate;
pub mod sidechain;
pub mod simple;
pub mod stereo;
pub mod telephone;
pub mod transient;
pub mod util;
pub mod vocal;

pub use razor_audio::effects::{Ctx, Processor};
pub use razor_core::registry::AUDIO_EXTRA_IDS as IMPLEMENTED;

use std::sync::Arc;

/// Hook this crate into razor-audio's mixer: unknown effect ids go to [`make`], and every
/// track's post-fader level goes to the global sidechain bus. Safe to call more than once.
/// Call it before building the first mixer (razor-runtime and razor-cli do).
pub fn install() {
    razor_audio::effects::set_extra_factory(make);
    razor_audio::mixer::set_level_publisher(publish_level);
}

fn publish_level(track: u64, rms: f32, at: i64) {
    sidechain::global().publish(track, rms, at);
}

/// Build the processor for an effect id with the global sidechain bus. None for ids this
/// crate doesn't implement. Same signature as `razor_audio::effects::make`.
pub fn make(
    kind: &str,
    rate: f64,
    channels: usize,
    max_block: usize,
) -> Option<Box<dyn Processor>> {
    make_with_bus(kind, rate, channels, max_block, sidechain::global())
}

/// [`make`] with an explicit sidechain bus (for a mixer that isn't the playback mixer).
pub fn make_with_bus(
    kind: &str,
    rate: f64,
    channels: usize,
    max_block: usize,
    bus: Arc<sidechain::SidechainBus>,
) -> Option<Box<dyn Processor>> {
    let ch = channels.clamp(1, util::MAX_CHANNELS);
    Some(match kind {
        "razor.audio.pitch_shift" => Box::new(pitch::PitchShift::new(rate, ch)),
        "razor.audio.multiband" => Box::new(multiband::Multiband::new(rate, ch)),
        "razor.audio.vocal_enhancer" => Box::new(vocal::VocalEnhancer::new(rate, ch)),
        "razor.audio.loudness_match" => Box::new(loudness::LoudnessGain::new(rate)),
        "razor.audio.stereo_width" => Box::new(stereo::StereoWidth::new(rate)),
        "razor.audio.mono" => Box::new(stereo::Mono),
        "razor.audio.chorus" => Box::new(modulation::Chorus::new(rate, ch)),
        "razor.audio.flanger" => Box::new(modulation::Flanger::new(rate, ch)),
        "razor.audio.phaser" => Box::new(modulation::Phaser::new(rate, ch)),
        "razor.audio.saturation" => Box::new(saturate::Saturation::new(rate, ch)),
        "razor.audio.bitcrusher" => Box::new(bitcrush::Bitcrusher::new(rate, ch)),
        "razor.audio.telephone" => Box::new(telephone::Telephone::new(rate, ch)),
        "razor.audio.low_shelf" => {
            Box::new(simple::SimpleFilter::new(simple::Shape::LowShelf, rate, ch))
        }
        "razor.audio.high_shelf" => Box::new(simple::SimpleFilter::new(
            simple::Shape::HighShelf,
            rate,
            ch,
        )),
        "razor.audio.notch" => Box::new(simple::SimpleFilter::new(simple::Shape::Notch, rate, ch)),
        "razor.audio.transient_shaper" => Box::new(transient::TransientShaper::new(rate, ch)),
        "razor.audio.room_tone" => Box::new(roomtone::RoomTone::new(rate, ch)),
        "razor.audio.sidechain_duck" => Box::new(sidechain::SidechainDuck::new(rate, bus)),
        _ => {
            let _ = max_block;
            return None;
        }
    })
}

/// An instance of `id` with settings that make it audibly work (for benchmarks, tests and UI
/// previews): defaults where the defaults already do something, otherwise a typical setting.
pub fn demo_instance(id: &str) -> Option<razor_core::EffectInstance> {
    use razor_core::Value;
    let mut e = razor_core::registry::get(id)?.instantiate(razor_core::EffectId(1));
    let mut set = |k: &str, v: Value| {
        if let Some(p) = e.params.get_mut(k) {
            p.value = v;
        }
    };
    match id {
        "razor.audio.pitch_shift" => set("semitones", Value::Float(5.0)),
        "razor.audio.loudness_match" => set("gain", Value::Float(4.5)),
        "razor.audio.transient_shaper" => {
            set("attack", Value::Float(50.0));
            set("sustain", Value::Float(-50.0));
        }
        "razor.audio.room_tone" => {
            set(
                "profile",
                Value::Text(roomtone::RoomToneProfile::pink(-60.0).to_param()),
            );
            set("mode", Value::Choice("add".into()));
        }
        "razor.audio.sidechain_duck" => set("source", Value::Text("1".into())),
        _ => {}
    }
    Some(e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use razor_core::registry;

    #[test]
    fn install_lets_the_mixer_build_every_extra_effect() {
        install();
        assert!(razor_audio::effects::has_extra_factory());
        for id in IMPLEMENTED {
            assert!(razor_audio::effects::make(id, 48000.0, 2, 512).is_some(), "{id}: the mixer can't build it");
        }
        // razor-audio's own effects still come from razor-audio.
        assert!(razor_audio::effects::make("razor.audio.eq", 48000.0, 2, 512).is_some());
    }

    #[test]
    fn every_extra_id_is_registered_and_builds() {
        for id in IMPLEMENTED {
            let d = registry::get(id).unwrap_or_else(|| panic!("{id} not registered"));
            assert_eq!(d.kind, registry::EffectKind::Audio, "{id}");
            assert!(!d.description.is_empty(), "{id}");
            for p in &d.params {
                assert!(
                    !p.help.is_empty()
                        || matches!(p.name, "mix" | "output" | "gain" | "mode" | "frequency"),
                    "{id}.{} has no help",
                    p.name
                );
            }
            for ch in [1, 2, 6] {
                for rate in [44100.0, 48000.0, 96000.0] {
                    assert!(make(id, rate, ch, 1024).is_some(), "{id} make failed");
                }
            }
            assert!(demo_instance(id).is_some());
        }
        assert!(
            make("razor.audio.eq", 48000.0, 2, 512).is_none(),
            "razor-audio's ids stay razor-audio's"
        );
    }
}
