//! Silence detection with an RMS gate. Streams: push interleaved audio, `finish` with a
//! threshold (or let it pick one between the room noise and the speech level).

use crate::formats::{FORMAT_VERSION, Silences, gate_levels};

/// Level curve resolution stored in `silences.json`, seconds.
pub const LEVEL_STEP: f64 = 0.02;
/// Shortest pause counted as dead air by default, seconds.
pub const DEFAULT_MIN_DURATION: f64 = 0.4;

pub struct LevelMeter {
    rate: u32,
    channels: usize,
    hop: usize,
    n: usize,
    acc: f64,
    levels: Vec<f32>,
    frames: u64,
}

pub fn to_db(mean_square: f64) -> f32 {
    if mean_square <= 1e-12 { -120.0 } else { (10.0 * mean_square.log10()).max(-120.0) as f32 }
}

impl LevelMeter {
    pub fn new(rate: u32, channels: u16) -> LevelMeter {
        LevelMeter {
            rate,
            channels: channels.max(1) as usize,
            hop: ((rate as f64 * LEVEL_STEP).round() as usize).max(1),
            n: 0,
            acc: 0.0,
            levels: Vec::new(),
            frames: 0,
        }
    }

    pub fn push(&mut self, interleaved: &[f32]) {
        let ch = self.channels;
        for frame in interleaved.chunks_exact(ch) {
            // Power average across channels: a sound on one side still counts.
            let mut p = 0.0f64;
            for &s in frame {
                p += (s as f64) * (s as f64);
            }
            self.acc += p / ch as f64;
            self.n += 1;
            if self.n == self.hop {
                // RMS of a full-scale sine is -3 dBFS here; +3.01 puts it at 0 like meters do.
                self.levels.push(((to_db(self.acc / self.hop as f64) + 3.01) * 10.0).round() / 10.0);
                self.acc = 0.0;
                self.n = 0;
            }
        }
        self.frames += (interleaved.len() / ch) as u64;
    }

    /// `threshold_db` None picks one from the level statistics (see [`auto_threshold`]).
    pub fn finish(mut self, threshold_db: Option<f32>, min_duration: f64) -> Silences {
        if self.n > self.hop / 2 {
            self.levels.push(((to_db(self.acc / self.n as f64) + 3.01) * 10.0).round() / 10.0);
        }
        let duration = self.frames as f64 / self.rate as f64;
        build(self.levels, LEVEL_STEP, duration, threshold_db, min_duration)
    }
}

/// 10th and 90th percentiles of a level curve, ignoring digital silence.
pub fn floor_and_speech(levels: &[f32]) -> (f32, f32) {
    let mut v: Vec<f32> = levels.iter().copied().filter(|&l| l > -119.0).collect();
    if v.is_empty() {
        return (-120.0, -120.0);
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let p = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    (p(0.10), p(0.90))
}

/// A threshold a third of the way from the noise floor up to the speech level, but at least
/// 6 dB over the floor and never above -25 or below -60 dBFS. Works for quiet rooms (floor -70,
/// speech -20 gives -53) and noisy ones (floor -45, speech -15 gives -35) alike.
pub fn auto_threshold(floor: f32, speech: f32) -> f32 {
    let t = floor + ((speech - floor) / 3.0).max(6.0);
    t.clamp(-60.0, -25.0)
}

pub fn build(levels: Vec<f32>, step: f64, duration: f64, threshold_db: Option<f32>, min_duration: f64) -> Silences {
    let (floor, speech) = floor_and_speech(&levels);
    let threshold = threshold_db.unwrap_or_else(|| auto_threshold(floor, speech));
    let ranges = gate_levels(&levels, step, threshold, min_duration, duration);
    Silences {
        version: FORMAT_VERSION,
        threshold_db: threshold,
        min_duration,
        noise_floor_db: floor,
        speech_level_db: speech,
        ranges,
        level_step: step,
        levels,
        duration,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_gaps_in_tone() {
        // 1 s tone, 1 s silence (with faint noise), 1 s tone, 0.2 s gap (too short), 1 s tone.
        let rate = 16_000;
        let mut s = Vec::new();
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.0005
        };
        let tone = |n: usize, s: &mut Vec<f32>| {
            for i in 0..n {
                s.push(0.3 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 16_000.0).sin());
            }
        };
        tone(rate, &mut s);
        for _ in 0..rate {
            s.push(noise());
        }
        tone(rate, &mut s);
        for _ in 0..rate / 5 {
            s.push(noise());
        }
        tone(rate, &mut s);
        let mut m = LevelMeter::new(rate as u32, 1);
        m.push(&s);
        let r = m.finish(None, DEFAULT_MIN_DURATION);
        assert_eq!(r.ranges.len(), 1, "{:?}", r.ranges);
        assert!((r.ranges[0].start - 1.0).abs() <= 0.021 && (r.ranges[0].end - 2.0).abs() <= 0.021, "{:?}", r.ranges[0]);
        assert!(r.noise_floor_db < -60.0 && r.speech_level_db > -15.0);
        // Re-thresholding from the stored curve finds the short gap too.
        assert_eq!(r.detect(r.threshold_db, 0.1).len(), 2);
    }
}
