//! Extra audio effects: pitch, multiband dynamics, voice helpers, modulation, color, utility
//! tools, room tone and sidechain ducking. Owned by the audio-extra agent. Every id here is
//! implemented by the `razor-audio-extra` crate (its tests check that), not by razor-audio, so
//! razor-audio's own coverage test skips the ids listed in [`AUDIO_EXTRA_IDS`].

use super::*;

/// Every id this file registers. razor-audio's mixer falls back to
/// `razor_audio_extra::make` for these.
pub const AUDIO_EXTRA_IDS: &[&str] = &[
    "razor.audio.pitch_shift",
    "razor.audio.multiband",
    "razor.audio.vocal_enhancer",
    "razor.audio.loudness_match",
    "razor.audio.stereo_width",
    "razor.audio.mono",
    "razor.audio.chorus",
    "razor.audio.flanger",
    "razor.audio.phaser",
    "razor.audio.saturation",
    "razor.audio.bitcrusher",
    "razor.audio.telephone",
    "razor.audio.low_shelf",
    "razor.audio.high_shelf",
    "razor.audio.notch",
    "razor.audio.transient_shaper",
    "razor.audio.room_tone",
    "razor.audio.sidechain_duck",
];

pub const MONO_MODES: &[&str] = &["mix", "left", "right", "swap"];
pub const SATURATION_MODES: &[&str] = &["tape", "tube", "hard"];
pub const TELEPHONE_STYLES: &[&str] = &["telephone", "cellphone", "am_radio", "walkie_talkie", "megaphone"];
pub const PHASER_STAGES: &[&str] = &["4", "6", "8", "12"];
pub const ROOM_TONE_MODES: &[&str] = &["fill", "add", "replace"];

fn hz(name: &'static str, label: &'static str, default: f64, min: f64, max: f64) -> ParamDescriptor {
    ParamDescriptor::float(name, label, default, min, max).unit("Hz").step(1.0)
}

fn ms(name: &'static str, label: &'static str, default: f64, min: f64, max: f64) -> ParamDescriptor {
    ParamDescriptor::float(name, label, default, min, max).unit("ms").step(0.1)
}

fn audio(id: &'static str, name: &'static str, description: &'static str) -> EffectDescriptor {
    EffectDescriptor::new(id, name, EffectKind::Audio, Category::Audio, description)
}

fn mix(default: f64) -> ParamDescriptor {
    ParamDescriptor::percent("mix", "Mix", default, 0.0, 100.0).help("Blend of processed and original signal. 100% is fully processed.")
}

fn band(d: EffectDescriptor, names: [&'static str; 3], labels: [&'static str; 3], thr: f64, ratio: f64) -> EffectDescriptor {
    d.param(ParamDescriptor::db(names[0], labels[0], thr, -60.0, 0.0).help("Level where this band starts compressing."))
        .param(ParamDescriptor::float(names[1], labels[1], ratio, 1.0, 20.0).unit(":1").step(0.1).help("Compression ratio for this band. 1 leaves it alone."))
        .param(ParamDescriptor::db(names[2], labels[2], 0.0, -24.0, 24.0).help("Level of this band after compression."))
}

pub fn descriptors() -> Vec<EffectDescriptor> {
    let mut multiband = audio(
        "razor.audio.multiband",
        "Multiband Compressor",
        "Three-band compressor with phase-coherent Linkwitz-Riley crossovers: lows, mids and highs are compressed separately, so a booming bass note no longer pumps the voice. With every ratio at 1 and band gains at 0 it is perfectly transparent. Defaults are gentle broadcast glue; for a dense voiceover lower the mid threshold to -30 dB.",
    )
    .param(hz("low_freq", "Low Crossover", 200.0, 40.0, 1000.0).soft(60.0, 600.0).help("Split between the low and mid bands."))
    .param(hz("high_freq", "High Crossover", 3000.0, 1000.0, 16000.0).soft(1500.0, 10000.0).help("Split between the mid and high bands."));
    multiband = band(multiband, ["low_threshold", "low_ratio", "low_gain"], ["Low Threshold", "Low Ratio", "Low Gain"], -24.0, 2.0);
    multiband = band(multiband, ["mid_threshold", "mid_ratio", "mid_gain"], ["Mid Threshold", "Mid Ratio", "Mid Gain"], -24.0, 2.0);
    multiband = band(multiband, ["high_threshold", "high_ratio", "high_gain"], ["High Threshold", "High Ratio", "High Gain"], -24.0, 2.0);
    multiband = multiband
        .param(ms("attack", "Attack", 15.0, 0.1, 200.0).help("How fast each band clamps down."))
        .param(ms("release", "Release", 150.0, 5.0, 2000.0).help("How fast each band lets go."))
        .param(ParamDescriptor::db("output", "Output", 0.0, -24.0, 24.0).help("Gain after the bands are summed."))
        .param(mix(100.0));

    vec![
        audio(
            "razor.audio.pitch_shift",
            "Pitch Shift",
            "Raises or lowers pitch without changing speed (phase vocoder). +12 semitones is an octave up. Keep Preserve Formants on for voice so it still sounds like a person rather than a chipmunk or a giant. Adds about 43 ms of latency, compensated on the timeline.",
        )
        .param(ParamDescriptor::float("semitones", "Semitones", 0.0, -24.0, 24.0).unit("st").step(1.0).help("Pitch change in semitones. 12 is one octave."))
        .param(ParamDescriptor::float("cents", "Fine Tune", 0.0, -100.0, 100.0).unit("cents").step(1.0).help("Fine pitch change; 100 cents is one semitone."))
        .param(ParamDescriptor::toggle("formant", "Preserve Formants", true).help("Keep the character of a voice while the pitch moves. Turn off for instruments and sound effects."))
        .param(mix(100.0)),
        multiband,
        audio(
            "razor.audio.vocal_enhancer",
            "Vocal Enhancer",
            "One-knob voiceover polish: cleans low rumble, trims mud, adds presence, evens the level with gentle compression and tames harsh s sounds. 50% suits most voiceovers; push toward 100% for a thin or distant mic, pull back if it gets edgy.",
        )
        .param(ParamDescriptor::percent("amount", "Amount", 50.0, 0.0, 100.0).help("How much enhancement. 0% leaves the voice alone."))
        .param(ParamDescriptor::choice("voice", "Voice", &["low", "high"], "low").help("low for deeper voices (presence around 3 kHz), high for higher voices (presence around 4.5 kHz, de-essing higher)."))
        .param(ParamDescriptor::db("output", "Output", 0.0, -12.0, 12.0)),
        audio(
            "razor.audio.loudness_match",
            "Loudness Match",
            "Static gain that brings a clip to a loudness target. Razor measures the clip (integrated LUFS) and writes the gain; set Target and run the match again to change it. -16 LUFS for web and podcasts, -14 for music streaming, -23 for broadcast. Ducks the gain if the peak would pass -1 dBTP.",
        )
        .param(ParamDescriptor::float("target", "Target", -16.0, -36.0, -6.0).unit("LUFS").step(0.5).fixed().help("Loudness the clip should reach."))
        .param(ParamDescriptor::db("gain", "Gain", 0.0, -48.0, 36.0).help("Gain applied, written by the loudness analysis. Edit to trim by hand."))
        .param(ParamDescriptor::float("measured", "Measured", -70.0, -70.0, 0.0).unit("LUFS").step(0.1).fixed().help("Integrated loudness the analysis measured before gain (read only)."))
        .param(ParamDescriptor::float("peak_ceiling", "Peak Ceiling", -1.0, -12.0, 0.0).unit("dBTP").step(0.1).fixed().help("The analysis will not raise the clip so far that its true peak passes this.")),
        audio(
            "razor.audio.stereo_width",
            "Stereo Width",
            "Widens or narrows the stereo image (mid/side). 100% is unchanged, 0% is mono, up to 200% is extra wide. Bass Mono keeps the low end centered so widening never makes the bass thin on speakers.",
        )
        .param(ParamDescriptor::percent("width", "Width", 130.0, 0.0, 200.0).help("Stereo width. Above 150% can sound phasey; check in mono."))
        .param(hz("bass_mono", "Bass Mono Below", 120.0, 0.0, 500.0).help("Everything below this is made mono. 0 turns it off."))
        .param(ParamDescriptor::db("output", "Output", 0.0, -12.0, 12.0)),
        audio(
            "razor.audio.mono",
            "Mono Maker",
            "Turns stereo into mono, or picks one side. Use left or right when a lav mic was recorded on only one channel and the other side is empty or noisy; mix sums both; swap exchanges left and right.",
        )
        .param(ParamDescriptor::choice("mode", "Mode", MONO_MODES, "mix").help("mix averages both sides; left or right copies that side to both; swap exchanges them.")),
        audio(
            "razor.audio.chorus",
            "Chorus",
            "Thickens a sound by layering slightly detuned, delayed copies, like several players at once. Subtle on voice (mix 20%), lush on guitars and pads.",
        )
        .param(ParamDescriptor::float("rate", "Rate", 0.8, 0.05, 8.0).unit("Hz").step(0.01).help("Speed of the detune wobble."))
        .param(ms("depth", "Depth", 3.0, 0.0, 10.0).help("How far the delay swings; more is more detuned."))
        .param(ms("delay", "Delay", 15.0, 5.0, 40.0).help("Base delay of the copies."))
        .param(ParamDescriptor::float("voices", "Voices", 2.0, 1.0, 4.0).step(1.0).fixed().help("Number of delayed copies."))
        .param(ParamDescriptor::percent("spread", "Stereo Spread", 100.0, 0.0, 100.0).help("Spreads the copies across left and right."))
        .param(mix(50.0)),
        audio(
            "razor.audio.flanger",
            "Flanger",
            "Jet-plane sweep from a very short delay that moves up and down. Feedback makes it ring more.",
        )
        .param(ParamDescriptor::float("rate", "Rate", 0.25, 0.01, 5.0).unit("Hz").step(0.01).help("Sweep speed."))
        .param(ms("delay", "Delay", 1.0, 0.1, 10.0).help("Shortest delay of the sweep."))
        .param(ms("depth", "Depth", 2.0, 0.0, 10.0).help("How far the sweep goes above the delay."))
        .param(ParamDescriptor::percent("feedback", "Feedback", 50.0, -95.0, 95.0).help("Resonance. Negative feedback gives a hollower sound."))
        .param(mix(50.0)),
        audio(
            "razor.audio.phaser",
            "Phaser",
            "Swirling notches that sweep through the spectrum (allpass stages). Classic on guitars, keys and drums; a slow, light phaser adds motion to pads.",
        )
        .param(ParamDescriptor::float("rate", "Rate", 0.5, 0.01, 8.0).unit("Hz").step(0.01).help("Sweep speed."))
        .param(hz("center", "Center", 1000.0, 100.0, 8000.0).help("Middle of the sweep."))
        .param(ParamDescriptor::percent("depth", "Depth", 70.0, 0.0, 100.0).help("How wide the sweep is (up to 2 octaves each way)."))
        .param(ParamDescriptor::choice("stages", "Stages", PHASER_STAGES, "4").help("More stages give more notches."))
        .param(ParamDescriptor::percent("feedback", "Feedback", 30.0, -95.0, 95.0).help("Makes the notches sharper and more resonant."))
        .param(mix(50.0)),
        audio(
            "razor.audio.saturation",
            "Saturation",
            "Warmth and grit. tape softly rounds peaks and adds mostly odd harmonics with a gentle top-end roll-off; tube adds even harmonics for a richer tone; hard is aggressive clipping distortion. Output level is compensated so louder does not fool your ears. 2x oversampled to keep aliasing down.",
        )
        .param(ParamDescriptor::choice("mode", "Mode", SATURATION_MODES, "tape"))
        .param(ParamDescriptor::db("drive", "Drive", 6.0, 0.0, 36.0).help("How hard the signal hits the saturator."))
        .param(ParamDescriptor::float("tone", "Tone", 0.0, -100.0, 100.0).step(1.0).help("Negative is darker, positive brighter."))
        .param(ParamDescriptor::db("output", "Output", 0.0, -24.0, 12.0))
        .param(mix(100.0)),
        audio(
            "razor.audio.bitcrusher",
            "Bitcrusher",
            "Lo-fi digital grit: fewer bits make it noisy and crunchy, a lower sample rate adds metallic aliasing. 8 bits and 11 kHz is classic retro game sound.",
        )
        .param(ParamDescriptor::float("bits", "Bits", 8.0, 1.0, 24.0).step(0.1).help("Bit depth. 16 is CD, 8 is retro, 4 is harsh."))
        .param(hz("sample_rate", "Sample Rate", 11025.0, 200.0, 48000.0).help("Rate the sound is held at. Lower is grittier."))
        .param(mix(100.0)),
        audio(
            "razor.audio.telephone",
            "Telephone / Radio",
            "Makes a voice sound like it comes through a phone, an old AM radio, a walkie-talkie or a megaphone: band-limited, a little distorted. Great for a voice on the other end of a call.",
        )
        .param(ParamDescriptor::choice("style", "Style", TELEPHONE_STYLES, "telephone").help("telephone is 300 to 3400 Hz; cellphone is narrower and grainier; am_radio is warmer; walkie_talkie is narrow and gritty; megaphone is honky and loud."))
        .param(ParamDescriptor::percent("drive", "Grit", 30.0, 0.0, 100.0).help("Distortion of the speaker and line."))
        .param(ParamDescriptor::db("output", "Output", 0.0, -12.0, 12.0))
        .param(mix(100.0)),
        audio("razor.audio.low_shelf", "Low Shelf", "Turns everything below the frequency up or down. Cut 2 to 4 dB at 150 Hz to clean boomy voice; boost for warmth.")
            .param(hz("frequency", "Frequency", 150.0, 20.0, 2000.0).help("Corner frequency."))
            .param(ParamDescriptor::db("gain", "Gain", -3.0, -24.0, 24.0))
            .param(ParamDescriptor::float("q", "Slope", 0.707, 0.3, 2.0).step(0.01).help("0.707 is smooth; higher adds a bump at the corner.")),
        audio("razor.audio.high_shelf", "High Shelf", "Turns everything above the frequency up or down. Boost 2 to 3 dB at 8 kHz for air; cut to tame hiss or harshness.")
            .param(hz("frequency", "Frequency", 8000.0, 1000.0, 20000.0).help("Corner frequency."))
            .param(ParamDescriptor::db("gain", "Gain", 3.0, -24.0, 24.0))
            .param(ParamDescriptor::float("q", "Slope", 0.707, 0.3, 2.0).step(0.01).help("0.707 is smooth; higher adds a bump at the corner.")),
        audio("razor.audio.notch", "Notch", "Removes one narrow frequency: a whine, a ringing tone or a single hum line. Find the frequency, keep Q high so nothing else changes.")
            .param(hz("frequency", "Frequency", 1000.0, 20.0, 20000.0))
            .param(ParamDescriptor::float("q", "Q", 10.0, 0.5, 100.0).step(0.1).help("Narrowness. 10 is narrow, 30 is surgical."))
            .param(ParamDescriptor::db("depth", "Depth", -60.0, -60.0, 0.0).help("How deep the cut is. -60 dB removes it completely.")),
        audio(
            "razor.audio.transient_shaper",
            "Transient Shaper",
            "Shapes the punch and tail of sounds without a threshold. Raise attack to make drums and plucks snap; lower it to soften clicks. Lower sustain to dry up room reverb on a voice or tighten drums; raise it for more body.",
        )
        .param(ParamDescriptor::percent("attack", "Attack", 0.0, -100.0, 100.0).help("Boost (positive) or soften (negative) the start of each sound."))
        .param(ParamDescriptor::percent("sustain", "Sustain", 0.0, -100.0, 100.0).help("Boost (positive) or cut (negative) the tail of each sound."))
        .param(ParamDescriptor::db("output", "Output", 0.0, -12.0, 12.0)),
        audio(
            "razor.audio.room_tone",
            "Room Tone Fill",
            "Generates background noise matched to a recording's room tone, to fill gaps after cutting out ums or silence so the background does not drop out. Razor analyzes a stretch of the clip with only room noise and writes the profile. fill adds tone only where the clip is quiet; add mixes it in throughout; replace outputs only the tone.",
        )
        .param(ParamDescriptor::text("profile", "Profile", "").help("Spectrum of the room tone, written by the room tone analysis (32 band levels in dB). Empty makes no sound."))
        .param(ParamDescriptor::choice("mode", "Mode", ROOM_TONE_MODES, "fill"))
        .param(ParamDescriptor::db("level", "Level", 0.0, -24.0, 12.0).help("Level relative to the analyzed room tone."))
        .param(ParamDescriptor::db("fill_threshold", "Fill Below", -50.0, -80.0, -20.0).help("In fill mode, tone fades in when the clip is quieter than this.")),
        audio(
            "razor.audio.sidechain_duck",
            "Sidechain Ducker",
            "Live ducking: turns this track down while another track (the source, usually the voice) is playing, and brings it back up in the pauses. Put it on the music track and set Source to the voice track's id. Unlike auto-duck it writes no keyframes and follows edits instantly.",
        )
        .param(ParamDescriptor::text("source", "Source Track", "").help("Id of the track whose level drives the ducking (a number, e.g. 3). Empty does nothing."))
        .param(ParamDescriptor::db("threshold", "Threshold", -35.0, -70.0, 0.0).help("Source level where ducking starts."))
        .param(ParamDescriptor::db("depth", "Depth", -12.0, -40.0, 0.0).help("How far this track goes down while the source plays. -12 dB is typical for music under voice."))
        .param(ms("attack", "Attack", 30.0, 1.0, 500.0).help("How fast it ducks."))
        .param(ms("hold", "Hold", 200.0, 0.0, 2000.0).help("How long it stays down after the source drops, so it does not pump between words."))
        .param(ms("release", "Release", 400.0, 10.0, 5000.0).help("How fast it comes back up.")),
    ]
}
