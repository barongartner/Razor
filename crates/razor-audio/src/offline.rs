//! Offline rendering for export and analysis: the same mixer as playback, run as fast as the
//! provider can feed it, on the sequence's own sample rate.

use crate::AudioProvider;
use crate::meters::LoudnessMeter;
use crate::mixer::{MAX_BLOCK, Mixer};
use razor_core::{AudioGraph, TimeRange};

/// Loudness targets.
pub const TARGET_SOCIAL_LUFS: f64 = -14.0;
pub const TARGET_PODCAST_LUFS: f64 = -16.0;
pub const TARGET_BROADCAST_LUFS: f64 = -23.0;
/// Peak ceiling streaming services ask for.
pub const DEFAULT_TRUE_PEAK_CEILING_DB: f64 = -1.0;

/// Render `range` of the graph to interleaved f32 at `graph.sample_rate`, `graph.channels`
/// (clamped to 1 or 2). Sample `i` is timeline time `range.start + i / rate`, on the exact
/// sample grid.
pub fn render_offline(graph: &AudioGraph, range: TimeRange, provider: &dyn AudioProvider) -> Vec<f32> {
    let ch = (graph.channels as usize).clamp(1, 2);
    let rate = graph.sample_rate;
    let total = frames_in(range, rate);
    let mut out = Vec::with_capacity(total * ch);
    render_stream(graph, range, provider, |chunk| {
        out.extend_from_slice(chunk);
        true
    });
    out
}

/// Render in chunks of up to `MAX_BLOCK` frames, handing each to `sink` (interleaved). Stop
/// early by returning false. Use this for long exports so nothing big sits in memory.
pub fn render_stream(graph: &AudioGraph, range: TimeRange, provider: &dyn AudioProvider, mut sink: impl FnMut(&[f32]) -> bool) {
    let ch = (graph.channels as usize).clamp(1, 2);
    let rate = graph.sample_rate;
    let mut mixer = Mixer::new(rate, ch);
    mixer.set_graph(graph);
    let start = range.start.samples(rate);
    let total = frames_in(range, rate);
    let mut buf = vec![0.0f32; MAX_BLOCK * ch];
    let mut done = 0usize;
    while done < total {
        let n = (total - done).min(MAX_BLOCK);
        mixer.render(provider, start + done as i64, n, &mut buf[..n * ch]);
        if !sink(&buf[..n * ch]) {
            return;
        }
        done += n;
    }
}

fn frames_in(range: TimeRange, rate: u32) -> usize {
    (range.end.samples(rate) - range.start.samples(rate)).max(0) as usize
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct LoudnessReport {
    /// Gated integrated loudness (EBU R128), LUFS. -inf for silence.
    pub integrated_lufs: f64,
    /// Loudness range, LU.
    pub range_lu: f64,
    /// Highest true peak (4x oversampled), dBTP.
    pub true_peak_db: f64,
    /// Highest sample peak, dBFS.
    pub sample_peak_db: f64,
    /// Loudest 400 ms window, LUFS.
    pub max_momentary_lufs: f64,
    /// Loudest 3 s window, LUFS.
    pub max_short_term_lufs: f64,
}

/// Measure the loudness of `range` of the graph as it would export.
pub fn loudness(graph: &AudioGraph, range: TimeRange, provider: &dyn AudioProvider) -> LoudnessReport {
    let ch = (graph.channels as usize).clamp(1, 2);
    let mut acc = LoudnessAccumulator::new(graph.sample_rate, ch);
    render_stream(graph, range, provider, |chunk| {
        acc.add(chunk);
        true
    });
    acc.report()
}

/// Loudness of samples you already have (interleaved).
pub fn loudness_of(samples: &[f32], rate: u32, channels: usize) -> LoudnessReport {
    let mut acc = LoudnessAccumulator::new(rate, channels);
    acc.add(samples);
    acc.report()
}

/// Feeds a loudness meter and tracks the loudest momentary and short-term windows (checked
/// every 100 ms, as R128 specifies).
pub struct LoudnessAccumulator {
    meter: LoudnessMeter,
    channels: usize,
    hop: usize,
    pending: usize,
    max_m: f64,
    max_s: f64,
}

impl LoudnessAccumulator {
    pub fn new(rate: u32, channels: usize) -> LoudnessAccumulator {
        LoudnessAccumulator {
            meter: LoudnessMeter::new(rate, channels),
            channels: channels.max(1),
            hop: (rate / 10) as usize,
            pending: 0,
            max_m: f64::NEG_INFINITY,
            max_s: f64::NEG_INFINITY,
        }
    }
    pub fn add(&mut self, interleaved: &[f32]) {
        let ch = self.channels;
        let mut rest = interleaved;
        while !rest.is_empty() {
            let frames = rest.len() / ch;
            let take = (self.hop - self.pending).min(frames).max(1);
            let (a, b) = rest.split_at((take * ch).min(rest.len()));
            self.meter.add(a);
            self.pending += take;
            if self.pending >= self.hop {
                self.pending = 0;
                self.max_m = self.max_m.max(self.meter.momentary());
                self.max_s = self.max_s.max(self.meter.short_term());
            }
            rest = b;
        }
    }
    pub fn report(&self) -> LoudnessReport {
        LoudnessReport {
            integrated_lufs: self.meter.integrated(),
            range_lu: self.meter.range(),
            true_peak_db: self.meter.true_peak_db(),
            sample_peak_db: self.meter.sample_peak_db(),
            max_momentary_lufs: self.max_m.max(self.meter.momentary()),
            max_short_term_lufs: self.max_s.max(self.meter.short_term()),
        }
    }
}

/// Gain in dB that brings `report` to `target_lufs` without pushing the true peak over
/// `true_peak_ceiling_db`. When the peak limits it, the result lands quieter than the target
/// (put a limiter on the master to get all the way). Silence gets 0.
pub fn normalize_gain_db(report: &LoudnessReport, target_lufs: f64, true_peak_ceiling_db: f64) -> f64 {
    if !report.integrated_lufs.is_finite() {
        return 0.0;
    }
    let want = target_lufs - report.integrated_lufs;
    if report.true_peak_db.is_finite() {
        want.min(true_peak_ceiling_db - report.true_peak_db)
    } else {
        want
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mixer::tests::{graph_with, seg};
    use crate::stretch::tests::{VecProvider, sine};
    use razor_core::*;

    #[test]
    fn offline_is_sample_exact_and_measures_loudness() {
        let prov = VecProvider { data: sine(1000.0, 12.0, 48000), channels: 1 };
        let mut g = graph_with(vec![seg(1, 1, 0.0, 12.0, 0.0)], vec![]);
        g.master_volume_db = -20.0 - gain_to_db_f(0.5);
        let range = TimeRange::new(Time::from_secs(1.0), Time::from_secs(11.0));
        let out = render_offline(&g, range, &prov);
        assert_eq!(out.len(), 10 * 48000 * 2);
        // A 0.5 sine, master at -13.98 dB: -20 dBFS peak, which reads -20 LUFS.
        let r = loudness(&g, range, &prov);
        assert!((r.integrated_lufs + 20.0).abs() < 0.15, "{r:?}");
        assert!((r.true_peak_db + 20.0).abs() < 0.15, "{r:?}");
        assert!((r.max_momentary_lufs + 20.0).abs() < 0.15);
        let gain = normalize_gain_db(&r, TARGET_SOCIAL_LUFS, DEFAULT_TRUE_PEAK_CEILING_DB);
        assert!((gain - 6.0).abs() < 0.15);
        // Peak-limited: a target of -0 LUFS can only go up to the -1 dBTP ceiling.
        let gain = normalize_gain_db(&r, 0.0, -1.0);
        assert!((gain - 19.0).abs() < 0.15);
        // Applying the gain lands on target.
        g.master_volume_db += normalize_gain_db(&r, TARGET_SOCIAL_LUFS, -1.0) as f32;
        let r2 = loudness(&g, range, &prov);
        assert!((r2.integrated_lufs - TARGET_SOCIAL_LUFS).abs() < 0.15, "{r2:?}");
    }

    fn gain_to_db_f(g: f64) -> f32 {
        (20.0 * g.log10()) as f32
    }
}
