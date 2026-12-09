//! Audio effects and the audio transitions (crossfade shapes). Owned by the audio agent. Every
//! id here needs a matching implementation in razor-audio (its tests check that).
//!
//! The constant power crossfade, `razor.transition.audio_crossfade`, lives in `transitions.rs`;
//! the other crossfade shapes live here.

use super::*;

/// Parameter names for the six EQ bands: on, type, freq, gain, q.
pub const EQ_BANDS: [[&str; 5]; 6] = [
    ["band1", "band1_type", "band1_freq", "band1_gain", "band1_q"],
    ["band2", "band2_type", "band2_freq", "band2_gain", "band2_q"],
    ["band3", "band3_type", "band3_freq", "band3_gain", "band3_q"],
    ["band4", "band4_type", "band4_freq", "band4_gain", "band4_q"],
    ["band5", "band5_type", "band5_freq", "band5_gain", "band5_q"],
    ["band6", "band6_type", "band6_freq", "band6_gain", "band6_q"],
];
pub const EQ_BAND_TYPES: &[&str] = &["bell", "low_shelf", "high_shelf", "notch"];
pub const EQ_SLOPES: &[&str] = &["12", "24", "48"];
const EQ_DEFAULTS: [(&str, f64); 6] =
    [("low_shelf", 100.0), ("bell", 250.0), ("bell", 1000.0), ("bell", 2500.0), ("bell", 6000.0), ("high_shelf", 10000.0)];
const BAND_LABELS: [[&str; 5]; 6] = [
    ["Band 1", "Band 1 Type", "Band 1 Frequency", "Band 1 Gain", "Band 1 Q"],
    ["Band 2", "Band 2 Type", "Band 2 Frequency", "Band 2 Gain", "Band 2 Q"],
    ["Band 3", "Band 3 Type", "Band 3 Frequency", "Band 3 Gain", "Band 3 Q"],
    ["Band 4", "Band 4 Type", "Band 4 Frequency", "Band 4 Gain", "Band 4 Q"],
    ["Band 5", "Band 5 Type", "Band 5 Frequency", "Band 5 Gain", "Band 5 Q"],
    ["Band 6", "Band 6 Type", "Band 6 Frequency", "Band 6 Gain", "Band 6 Q"],
];

fn hz(name: &'static str, label: &'static str, default: f64, min: f64, max: f64) -> ParamDescriptor {
    ParamDescriptor::float(name, label, default, min, max).unit("Hz").step(1.0)
}

fn ms(name: &'static str, label: &'static str, default: f64, min: f64, max: f64) -> ParamDescriptor {
    ParamDescriptor::float(name, label, default, min, max).unit("ms").step(0.1)
}

fn eq() -> EffectDescriptor {
    let mut d = EffectDescriptor::new(
        "razor.audio.eq",
        "Parametric EQ",
        EffectKind::Audio,
        Category::Audio,
        "Six-band parametric EQ with a high-pass and a low-pass filter. Every band starts at 0 dB, so only the bands you change do anything. Use the high-pass at 80 to 100 Hz to clean rumble from voice, cut 200 to 400 Hz for mud, boost 3 to 5 kHz for presence.",
    )
    .param(ParamDescriptor::toggle("hpf", "High-Pass", false).help("Turn on the high-pass (low cut) filter."))
    .param(hz("hpf_freq", "High-Pass Frequency", 80.0, 10.0, 2000.0).soft(20.0, 500.0).help("Everything below this is cut."))
    .param(ParamDescriptor::choice("hpf_slope", "High-Pass Slope", EQ_SLOPES, "24").help("Steepness in dB per octave."))
    .param(ParamDescriptor::toggle("lpf", "Low-Pass", false).help("Turn on the low-pass (high cut) filter."))
    .param(hz("lpf_freq", "Low-Pass Frequency", 16000.0, 200.0, 22000.0).help("Everything above this is cut."))
    .param(ParamDescriptor::choice("lpf_slope", "Low-Pass Slope", EQ_SLOPES, "24").help("Steepness in dB per octave."));
    for (b, names) in EQ_BANDS.iter().enumerate() {
        let (kind, freq) = EQ_DEFAULTS[b];
        let labels = BAND_LABELS[b];
        d = d
            .param(ParamDescriptor::toggle(names[0], labels[0], true).help("Band on or off."))
            .param(
                ParamDescriptor::choice(names[1], labels[1], EQ_BAND_TYPES, kind)
                    .help("bell boosts or cuts around the frequency; low_shelf and high_shelf move everything below or above it; notch removes a narrow slice."),
            )
            .param(hz(names[2], labels[2], freq, 20.0, 20000.0).help("Center (bell, notch) or corner (shelves) frequency."))
            .param(ParamDescriptor::db(names[3], labels[3], 0.0, -24.0, 24.0).help("Boost or cut. 0 dB leaves the band alone."))
            .param(ParamDescriptor::float(names[4], labels[4], 1.0, 0.1, 20.0).soft(0.3, 10.0).help("Width: higher is narrower. 0.7 is broad, 4 is surgical."));
    }
    d
}

pub fn descriptors() -> Vec<EffectDescriptor> {
    vec![
        EffectDescriptor::new("razor.audio.gain", "Gain", EffectKind::Audio, Category::Audio, "Plain gain in dB.")
            .param(ParamDescriptor::db("gain", "Gain", 0.0, -96.0, 24.0)),
        EffectDescriptor::new(
            "razor.audio.channels",
            "Audio Channels",
            EffectKind::Audio,
            Category::Audio,
            "Which source channels the clip plays (Clip > Audio Channels): stereo as recorded, left or right on both sides (one mic per channel), mono (both summed) or swap.",
        )
        .param(ParamDescriptor::choice("mode", "Channels", crate::ops::CHANNEL_MODES, "stereo").help("stereo, left, right, mono or swap.")),
        eq(),
        EffectDescriptor::new(
            "razor.audio.compressor",
            "Compressor",
            EffectKind::Audio,
            Category::Audio,
            "Evens out loud and quiet parts. Anything above the threshold is turned down by the ratio. For voice try threshold -20 dB, ratio 3, attack 10 ms, release 120 ms, then add makeup gain.",
        )
        .param(ParamDescriptor::db("threshold", "Threshold", -20.0, -60.0, 0.0).help("Level where compression starts."))
        .param(ParamDescriptor::float("ratio", "Ratio", 3.0, 1.0, 20.0).unit(":1").step(0.1).help("4 means 4 dB over the threshold comes out as 1 dB over."))
        .param(ms("attack", "Attack", 10.0, 0.1, 200.0).help("How fast it clamps down on a loud sound."))
        .param(ms("release", "Release", 120.0, 5.0, 2000.0).help("How fast it lets go after."))
        .param(ParamDescriptor::db("knee", "Knee", 6.0, 0.0, 24.0).help("Soft knee width; 0 is a hard knee."))
        .param(ParamDescriptor::db("makeup", "Makeup Gain", 0.0, -12.0, 24.0).help("Gain added after compression to win the level back."))
        .param(ParamDescriptor::percent("mix", "Mix", 100.0, 0.0, 100.0).help("Below 100% blends in the uncompressed signal (parallel compression).")),
        EffectDescriptor::new(
            "razor.audio.limiter",
            "Limiter",
            EffectKind::Audio,
            Category::Audio,
            "Brick-wall limiter with lookahead: nothing gets past the ceiling, including peaks between samples. Put it last on the master to stop clipping; raise input gain to make things louder.",
        )
        .param(ParamDescriptor::db("input", "Input Gain", 0.0, 0.0, 24.0).help("Gain pushed into the limiter."))
        .param(ParamDescriptor::db("ceiling", "Ceiling", -1.0, -24.0, 0.0).help("Highest level the output can reach. -1 dB is safe for streaming services."))
        .param(ms("release", "Release", 60.0, 1.0, 1000.0).help("How fast gain comes back after a peak."))
        .param(ms("lookahead", "Lookahead", 1.5, 0.0, 10.0).fixed().help("How far ahead it looks for peaks. Adds this much delay, compensated on the timeline."))
        .param(ParamDescriptor::toggle("true_peak", "True Peak", true).help("Also catch peaks between samples (4x oversampled detection).")),
        EffectDescriptor::new(
            "razor.audio.gate",
            "Noise Gate",
            EffectKind::Audio,
            Category::Audio,
            "Mutes the signal when it falls below the threshold, so room noise between words or hits disappears. Set the threshold just above the noise floor.",
        )
        .param(ParamDescriptor::db("threshold", "Threshold", -45.0, -90.0, 0.0).help("Below this the gate closes."))
        .param(ParamDescriptor::db("range", "Range", -60.0, -96.0, 0.0).help("How far the gate turns things down when closed."))
        .param(ms("attack", "Attack", 1.0, 0.05, 100.0).help("How fast it opens."))
        .param(ms("hold", "Hold", 60.0, 0.0, 1000.0).help("How long it stays open after the signal drops."))
        .param(ms("release", "Release", 150.0, 5.0, 2000.0).help("How fast it closes.")),
        EffectDescriptor::new(
            "razor.audio.denoise",
            "Noise Removal",
            EffectKind::Audio,
            Category::Audio,
            "Removes steady background noise (fans, hiss, traffic, room tone) from speech with the RNNoise neural model. Runs live. Works best on voice; lower the amount if words sound watery.",
        )
        .param(ParamDescriptor::percent("amount", "Amount", 100.0, 0.0, 100.0).help("How much of the noise to remove. 100% is all of it; lower blends the original back in.")),
        EffectDescriptor::new(
            "razor.audio.deesser",
            "De-Esser",
            EffectKind::Audio,
            Category::Audio,
            "Turns down harsh s and sh sounds in voice without touching the rest. Lower the threshold until the sibilance calms down.",
        )
        .param(hz("frequency", "Frequency", 6000.0, 2000.0, 12000.0).help("Sibilance lives above this frequency; 5 to 7 kHz for most voices."))
        .param(ParamDescriptor::db("threshold", "Threshold", -30.0, -60.0, 0.0).help("Sibilance louder than this gets reduced."))
        .param(ParamDescriptor::db("reduction", "Max Reduction", 10.0, 0.0, 24.0).help("Most it will turn the s sounds down.")),
        EffectDescriptor::new(
            "razor.audio.hum",
            "Hum Removal",
            EffectKind::Audio,
            Category::Audio,
            "Notches out electrical hum and its harmonics. 60 Hz in North America, 50 Hz in Europe and most of the rest of the world.",
        )
        .param(ParamDescriptor::choice("frequency", "Frequency", &["50", "60"], "60").help("Mains frequency of the hum."))
        .param(ParamDescriptor::float("harmonics", "Harmonics", 4.0, 1.0, 8.0).step(1.0).fixed().help("How many multiples of the hum frequency to remove too."))
        .param(ParamDescriptor::float("q", "Narrowness", 30.0, 5.0, 100.0).step(1.0).help("Higher is a narrower notch that touches less of the audio."))
        .param(ParamDescriptor::percent("amount", "Amount", 100.0, 0.0, 100.0)),
        EffectDescriptor::new(
            "razor.audio.reverb",
            "Reverb",
            EffectKind::Audio,
            Category::Audio,
            "Room reverb (Freeverb style). Small room size and low wet for a touch of space; big room size for a hall.",
        )
        .param(ParamDescriptor::percent("room_size", "Room Size", 50.0, 0.0, 100.0))
        .param(ParamDescriptor::percent("damping", "Damping", 50.0, 0.0, 100.0).help("How fast high frequencies die away in the tail."))
        .param(ParamDescriptor::percent("width", "Width", 100.0, 0.0, 100.0).help("Stereo width of the tail."))
        .param(ms("pre_delay", "Pre-Delay", 10.0, 0.0, 200.0).help("Gap before the reverb starts."))
        .param(ParamDescriptor::percent("wet", "Wet", 25.0, 0.0, 100.0).help("Reverb level."))
        .param(ParamDescriptor::percent("dry", "Dry", 100.0, 0.0, 100.0).help("Original signal level.")),
        EffectDescriptor::new("razor.audio.delay", "Delay", EffectKind::Audio, Category::Audio, "Echo. Time sets the gap between repeats, feedback how many repeats there are.")
            .param(ms("time", "Time", 250.0, 1.0, 2000.0).step(1.0))
            .param(ParamDescriptor::percent("feedback", "Feedback", 35.0, 0.0, 95.0).help("How much of each echo feeds the next."))
            .param(ParamDescriptor::percent("mix", "Mix", 30.0, 0.0, 100.0))
            .param(hz("tone", "Tone", 6000.0, 500.0, 20000.0).help("Echoes get darker above this frequency."))
            .param(ParamDescriptor::toggle("ping_pong", "Ping-Pong", false).help("Echoes bounce between left and right.")),
        EffectDescriptor::new(
            "razor.audio.tone",
            "Bass and Treble",
            EffectKind::Audio,
            Category::Audio,
            "Simple bass and treble shelves, like a stereo's tone knobs.",
        )
        .param(ParamDescriptor::db("bass", "Bass", 0.0, -15.0, 15.0))
        .param(hz("bass_freq", "Bass Frequency", 120.0, 40.0, 500.0))
        .param(ParamDescriptor::db("treble", "Treble", 0.0, -15.0, 15.0))
        .param(hz("treble_freq", "Treble Frequency", 8000.0, 2000.0, 16000.0)),
        EffectDescriptor::new(
            "razor.transition.audio_constant_gain",
            "Constant Gain",
            EffectKind::AudioTransition,
            Category::Transition,
            "Audio crossfade with straight-line gain. Can dip slightly in the middle; use it when constant power sounds too loud at the cut.",
        ),
        EffectDescriptor::new(
            "razor.transition.audio_exponential",
            "Exponential Fade",
            EffectKind::AudioTransition,
            Category::Transition,
            "Audio fade that sounds smooth to the ear: the outgoing clip drops away quickly and the incoming one swells in late. Best for fading to or from silence.",
        ),
    ]
}
