//! Sampled curves (loudness, crowd energy, motion, novelty) and the statistics the algorithms
//! need from them. Everything here is plain arithmetic over `Vec<f32>`, so a curve for a whole
//! hour (36,000 samples at 100 ms) is cheap to scan many times.

use razor_core::{Time, TimeRange};
use serde::{Deserialize, Serialize};

/// A curve sampled every `hop` from `start`. Loudness curves are in dB (short-term LUFS or RMS
/// dBFS); other curves (crowd energy, motion, novelty) can be in any unit where higher means
/// more. Algorithms scale each curve by its own percentiles, so units never need to match.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    /// Time of `values[0]`.
    pub start: Time,
    /// Spacing between samples. Must be above zero.
    pub hop: Time,
    pub values: Vec<f32>,
}

impl Envelope {
    pub fn new(start: Time, hop: Time, values: Vec<f32>) -> Envelope {
        Envelope { start, hop, values }
    }

    /// Sample `f` every `hop` across `range`.
    pub fn from_fn(range: TimeRange, hop: Time, f: impl Fn(Time) -> f32) -> Envelope {
        let hop = if hop.0 > 0 { hop } else { Time::from_millis(100) };
        let n = if range.is_empty() { 0 } else { ((range.duration().0 + hop.0 - 1) / hop.0) as usize };
        let values = (0..n).map(|i| f(range.start + Time(hop.0 * i as i64))).collect();
        Envelope { start: range.start, hop, values }
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty() || self.hop.0 <= 0
    }
    pub fn len(&self) -> usize {
        self.values.len()
    }
    /// Time just past the last sample.
    pub fn end(&self) -> Time {
        self.start + Time(self.hop.0 * self.values.len() as i64)
    }
    pub fn time_of(&self, i: usize) -> Time {
        self.start + Time(self.hop.0 * i as i64)
    }
    /// Index of the sample at or before `t` (clamped).
    pub fn index_at(&self, t: Time) -> usize {
        if self.is_empty() {
            return 0;
        }
        let i = (t - self.start).0.div_euclid(self.hop.0);
        i.clamp(0, self.values.len() as i64 - 1) as usize
    }

    /// Value at `t`, linear between samples and held past the ends. 0 when empty.
    pub fn at(&self, t: Time) -> f32 {
        if self.is_empty() {
            return 0.0;
        }
        let x = (t - self.start).0 as f64 / self.hop.0 as f64;
        if x <= 0.0 {
            return self.values[0];
        }
        let last = self.values.len() - 1;
        if x >= last as f64 {
            return self.values[last];
        }
        let i = x.floor() as usize;
        let k = (x - i as f64) as f32;
        self.values[i] + (self.values[i + 1] - self.values[i]) * k
    }

    /// Indices of the samples whose time falls inside `r`.
    pub fn index_range(&self, r: TimeRange) -> std::ops::Range<usize> {
        if self.is_empty() || r.is_empty() {
            return 0..0;
        }
        let first = |t: Time| -> usize {
            let d = (t - self.start).0;
            if d <= 0 { 0 } else { (((d + self.hop.0 - 1) / self.hop.0) as usize).min(self.values.len()) }
        };
        let a = first(r.start);
        let b = first(r.end);
        a..b.max(a)
    }

    /// Mean over `r`; the value at its middle when no sample falls inside.
    pub fn mean(&self, r: TimeRange) -> f32 {
        let ix = self.index_range(r);
        if ix.is_empty() {
            return self.at(Time((r.start.0 + r.end.0) / 2));
        }
        let n = ix.len() as f64;
        (self.values[ix].iter().map(|v| *v as f64).sum::<f64>() / n) as f32
    }

    /// Largest value in `r`; the value at its middle when no sample falls inside.
    pub fn max(&self, r: TimeRange) -> f32 {
        let ix = self.index_range(r);
        if ix.is_empty() {
            return self.at(Time((r.start.0 + r.end.0) / 2));
        }
        self.values[ix].iter().copied().fold(f32::NEG_INFINITY, f32::max)
    }

    /// The `p`th percentile (0..100) of every sample.
    pub fn percentile(&self, p: f64) -> f32 {
        percentile(&self.values, p)
    }

    /// The same curve on a new grid. Each new sample is the mean of the old samples in its
    /// slot (or the interpolated value when the slot holds none), so downsampling keeps peaks
    /// honest and upsampling stays smooth.
    pub fn resample(&self, range: TimeRange, hop: Time) -> Envelope {
        let hop = if hop.0 > 0 { hop } else { self.hop };
        Envelope::from_fn(range, hop, |t| {
            if hop > self.hop {
                self.mean(TimeRange::at(t - Time(hop.0 / 2), hop))
            } else {
                self.at(t)
            }
        })
    }

    /// Centred moving average over `window`.
    pub fn smooth(&self, window: Time) -> Envelope {
        let w = if self.hop.0 > 0 { (window.0 / self.hop.0).max(1) as usize } else { 1 };
        Envelope { start: self.start, hop: self.hop, values: moving_average(&self.values, w) }
    }
}

/// Centred moving average with a window of `w` samples (odd or even), shrinking at the ends.
pub fn moving_average(v: &[f32], w: usize) -> Vec<f32> {
    if w <= 1 || v.is_empty() {
        return v.to_vec();
    }
    let mut pre = Vec::with_capacity(v.len() + 1);
    pre.push(0.0f64);
    for x in v {
        pre.push(pre.last().unwrap() + *x as f64);
    }
    let half = w / 2;
    (0..v.len())
        .map(|i| {
            let a = i.saturating_sub(half);
            let b = (i + w - half).min(v.len());
            ((pre[b] - pre[a]) / (b - a) as f64) as f32
        })
        .collect()
}

/// The `p`th percentile (0..100) of `values`, ignoring NaNs. 0 when there are none.
pub fn percentile(values: &[f32], p: f64) -> f32 {
    percentiles(values, &[p])[0]
}

/// Several percentiles from one sort.
pub fn percentiles(values: &[f32], ps: &[f64]) -> Vec<f32> {
    let mut v: Vec<f32> = values.iter().copied().filter(|x| x.is_finite()).collect();
    if v.is_empty() {
        return vec![0.0; ps.len()];
    }
    v.sort_unstable_by(|a, b| a.total_cmp(b));
    ps.iter()
        .map(|p| {
            let pos = (p.clamp(0.0, 100.0) / 100.0) * (v.len() - 1) as f64;
            let i = pos.floor() as usize;
            let k = (pos - i as f64) as f32;
            if i + 1 < v.len() { v[i] + (v[i + 1] - v[i]) * k } else { v[i] }
        })
        .collect()
}

/// Robust 0..1 scaling: `lo` maps to 0, `hi` to 1, clamped.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Norm {
    pub lo: f32,
    pub hi: f32,
}

impl Norm {
    /// Scale between two percentiles of `values` (20 and 95 suit loudness: noise floor to
    /// loud speech).
    pub fn percentiles(values: &[f32], lo_p: f64, hi_p: f64) -> Norm {
        let p = percentiles(values, &[lo_p, hi_p]);
        Norm { lo: p[0], hi: p[1] }
    }
    pub fn apply(&self, v: f32) -> f32 {
        let span = self.hi - self.lo;
        if !(span > 1e-6) {
            return if v > self.lo { 1.0 } else { 0.0 };
        }
        ((v - self.lo) / span).clamp(0.0, 1.0)
    }
}

/// Indices of local maxima in `v` that are at least `min_gap` samples from any higher peak,
/// strongest first. Plateaus count once (their first sample).
pub fn peaks(v: &[f32], min_gap: usize) -> Vec<usize> {
    let n = v.len();
    let mut cand: Vec<usize> = (0..n)
        .filter(|&i| {
            let l = if i > 0 { v[i - 1] } else { f32::NEG_INFINITY };
            let r = if i + 1 < n { v[i + 1] } else { f32::NEG_INFINITY };
            v[i].is_finite() && v[i] > l && v[i] >= r
        })
        .collect();
    cand.sort_by(|a, b| v[*b].total_cmp(&v[*a]).then(a.cmp(b)));
    let mut taken = vec![false; n];
    let mut out = Vec::new();
    for i in cand {
        let a = i.saturating_sub(min_gap);
        let b = (i + min_gap + 1).min(n);
        if taken[a..b].iter().any(|t| *t) {
            continue;
        }
        taken[i] = true;
        out.push(i);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: i64) -> Time {
        Time::from_millis(v)
    }

    #[test]
    fn sampling_and_stats() {
        let e = Envelope::new(ms(1000), ms(100), vec![0.0, 1.0, 2.0, 3.0, 4.0]);
        assert_eq!(e.end(), ms(1500));
        assert_eq!(e.at(ms(0)), 0.0);
        assert_eq!(e.at(ms(1150)), 1.5);
        assert_eq!(e.at(ms(9000)), 4.0);
        assert_eq!(e.index_range(TimeRange::new(ms(1100), ms(1300))), 1..3);
        assert_eq!(e.index_range(TimeRange::new(ms(1050), ms(1100))), 1..1);
        assert_eq!(e.mean(TimeRange::new(ms(1100), ms(1300))), 1.5);
        assert_eq!(e.mean(TimeRange::new(ms(1050), ms(1100))), 0.75);
        assert_eq!(e.max(TimeRange::new(ms(0), ms(9000))), 4.0);
        assert_eq!(e.index_at(ms(1290)), 2);
        assert_eq!(e.index_at(ms(-5000)), 0);
        assert_eq!(percentile(&[3.0, 1.0, 2.0, f32::NAN], 50.0), 2.0);
        assert_eq!(percentile(&[], 50.0), 0.0);
        let empty = Envelope::new(Time::ZERO, ms(100), vec![]);
        assert_eq!(empty.at(ms(5)), 0.0);
        assert_eq!(empty.mean(TimeRange::new(ms(0), ms(100))), 0.0);
    }

    #[test]
    fn resample_and_smooth() {
        let e = Envelope::from_fn(TimeRange::new(Time::ZERO, ms(1000)), ms(10), |t| if t < ms(500) { 0.0 } else { 10.0 });
        assert_eq!(e.len(), 100);
        let r = e.resample(TimeRange::new(Time::ZERO, ms(1000)), ms(100));
        assert_eq!(r.len(), 10);
        assert_eq!(r.values[2], 0.0);
        assert_eq!(r.values[8], 10.0);
        let s = e.smooth(ms(100));
        assert!(s.values[50] > 0.0 && s.values[50] < 10.0);
        assert_eq!(s.values[0], 0.0);
        assert_eq!(moving_average(&[1.0, 1.0, 4.0], 1), vec![1.0, 1.0, 4.0]);
    }

    #[test]
    fn norm_and_peaks() {
        let n = Norm::percentiles(&[0.0, 5.0, 10.0], 0.0, 100.0);
        assert_eq!(n.apply(5.0), 0.5);
        assert_eq!(n.apply(20.0), 1.0);
        let flat = Norm { lo: 1.0, hi: 1.0 };
        assert_eq!(flat.apply(2.0), 1.0);
        let v = [0.0, 3.0, 1.0, 5.0, 1.0, 2.0, 2.0, 0.0, 4.0];
        assert_eq!(peaks(&v, 1), vec![3, 8, 1, 5]);
        // Index 1 sits two samples from the bigger peak at 3, so a gap of 2 drops it.
        assert_eq!(peaks(&v, 2), vec![3, 8]);
    }
}
