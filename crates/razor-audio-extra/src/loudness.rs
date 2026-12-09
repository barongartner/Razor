//! Loudness Match: an offline analysis that finds the gain bringing a clip to a LUFS target,
//! and the static gain effect (`razor.audio.loudness_match`) that applies it.
//!
//! Flow for the Ask AI tool or the UI: decode the clip (its source range, before clip effects),
//! feed it to [`LoudnessAnalyzer`] (or call [`analyze`]), then write [`LoudnessMatch::params`]
//! into the clip's `razor.audio.loudness_match` instance through the project's set-param op.

use crate::util::*;
use ebur128::{EbuR128, Mode};
use razor_audio::effects::GainRamp;
use razor_core::EffectInstance;

/// Result of a loudness analysis.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct LoudnessMatch {
    /// Integrated loudness (LUFS) before gain. -70 for silence.
    pub measured_lufs: f64,
    /// Highest true peak over all channels, dBTP.
    pub true_peak_db: f64,
    /// Gain to apply.
    pub gain_db: f64,
    /// True when the gain was held back so the true peak stays under the ceiling (the clip
    /// lands quieter than the target; add a limiter to go all the way).
    pub limited_by_peak: bool,
}

impl LoudnessMatch {
    /// Parameter values for `razor.audio.loudness_match`: `gain`, `measured`.
    pub fn params(&self) -> [(&'static str, f64); 2] {
        [
            ("gain", self.gain_db),
            ("measured", self.measured_lufs.max(-70.0)),
        ]
    }
}

/// Streaming loudness analysis for long clips.
pub struct LoudnessAnalyzer {
    ebu: EbuR128,
    channels: usize,
}

impl LoudnessAnalyzer {
    pub fn new(channels: usize, rate: u32) -> LoudnessAnalyzer {
        let channels = channels.max(1);
        let ebu =
            EbuR128::new(channels as u32, rate, Mode::I | Mode::TRUE_PEAK).expect("ebur128 init");
        LoudnessAnalyzer { ebu, channels }
    }
    /// Interleaved samples, `channels` per frame.
    pub fn push(&mut self, interleaved: &[f32]) {
        let n = interleaved.len() / self.channels * self.channels;
        if n > 0 {
            let _ = self.ebu.add_frames_f32(&interleaved[..n]);
        }
    }
    pub fn finish(&self, target_lufs: f64, peak_ceiling_db: f64) -> LoudnessMatch {
        let measured = self.ebu.loudness_global().unwrap_or(f64::NEG_INFINITY);
        let mut peak = 0.0f64;
        for c in 0..self.channels {
            peak = peak.max(self.ebu.true_peak(c as u32).unwrap_or(0.0));
        }
        let true_peak_db = gain_to_db(peak);
        if !measured.is_finite() || measured < -69.0 {
            return LoudnessMatch {
                measured_lufs: -70.0,
                true_peak_db,
                gain_db: 0.0,
                limited_by_peak: false,
            };
        }
        let want = target_lufs - measured;
        let room = peak_ceiling_db - true_peak_db;
        let (gain, limited) = if want > room {
            (room, true)
        } else {
            (want, false)
        };
        LoudnessMatch {
            measured_lufs: measured,
            true_peak_db,
            gain_db: gain.clamp(-48.0, 36.0),
            limited_by_peak: limited,
        }
    }
}

/// One-shot analysis of interleaved samples.
pub fn analyze(
    interleaved: &[f32],
    channels: usize,
    rate: u32,
    target_lufs: f64,
    peak_ceiling_db: f64,
) -> LoudnessMatch {
    let mut a = LoudnessAnalyzer::new(channels, rate);
    a.push(interleaved);
    a.finish(target_lufs, peak_ceiling_db)
}

/// Gains for several clips so they all land on the same target (each analyzed separately).
pub fn match_clips<'a>(
    clips: impl IntoIterator<Item = (&'a [f32], usize, u32)>,
    target_lufs: f64,
    peak_ceiling_db: f64,
) -> Vec<LoudnessMatch> {
    clips
        .into_iter()
        .map(|(s, ch, rate)| analyze(s, ch, rate, target_lufs, peak_ceiling_db))
        .collect()
}

/// The effect: the `gain` parameter (keyframable), ramped so edits never click.
pub struct LoudnessGain {
    ramp: GainRamp,
}

impl LoudnessGain {
    pub fn new(rate: f64) -> LoudnessGain {
        LoudnessGain {
            ramp: GainRamp::new(rate),
        }
    }
}

impl Processor for LoudnessGain {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let g = db_to_gain(pf(e, "gain", ctx.t, 0.0)) as f32;
        self.ramp.apply_const(g, buf);
    }
    fn reset(&mut self) {
        self.ramp.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::testing::*;

    fn interleave(l: &[f32], r: &[f32]) -> Vec<f32> {
        l.iter().zip(r).flat_map(|(a, b)| [*a, *b]).collect()
    }

    #[test]
    fn brings_quiet_clip_to_target() {
        let n = 48000 * 5;
        let l: Vec<f32> = noise(n, 0.05, 7);
        let r: Vec<f32> = noise(n, 0.05, 8);
        let m = analyze(&interleave(&l, &r), 2, 48000, -16.0, -1.0);
        assert!(!m.limited_by_peak);
        // Apply through the effect and re-measure.
        let mut e = inst("razor.audio.loudness_match");
        for (k, v) in m.params() {
            setf(&mut e, k, v);
        }
        let y = run_id(&e, &[l, r]);
        let after = analyze(&interleave(&y[0], &y[1]), 2, 48000, -16.0, -1.0);
        assert!(
            (after.measured_lufs + 16.0).abs() < 0.1,
            "measured {} after gain {}",
            after.measured_lufs,
            m.gain_db
        );
    }

    #[test]
    fn peak_ceiling_holds_gain_back() {
        // A sparse click track: low loudness but full-scale peaks.
        let mut x = vec![0.0f32; 48000 * 4];
        for k in (0..x.len()).step_by(12000) {
            x[k] = 0.9;
        }
        let m = analyze(&x, 1, 48000, -16.0, -1.0);
        assert!(m.limited_by_peak);
        assert!(m.true_peak_db + m.gain_db <= -1.0 + 1e-9);
    }

    #[test]
    fn silence_gets_no_gain() {
        let m = analyze(&vec![0.0; 96000], 2, 48000, -16.0, -1.0);
        assert_eq!(m.gain_db, 0.0);
        assert_eq!(m.measured_lufs, -70.0);
    }
}
