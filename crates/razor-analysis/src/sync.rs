//! Audio sync for multicam and merged clips: line two recordings of the same moment up by
//! cross-correlating their loudness envelopes.
//!
//! 1. Each file streams through a decoder once into a 1 kHz log-energy envelope (1 ms frames;
//!    an hour is 3.6 M floats, 14 MB).
//! 2. Coarse: the envelopes averaged down to 100 Hz, high-passed (so the room tone level and
//!    slow fades don't matter) and cross-correlated with one FFT. That finds the offset to
//!    10 ms anywhere in the files.
//! 3. Fine: the 1 kHz envelopes correlated directly within +-20 ms of the coarse answer, with a
//!    parabola through the peak, for sub-millisecond offsets.
//!
//! Sign convention: `offset` is where B starts on A's clock. `A(t + offset) == B(t)`: positive
//! means B started recording after A.

use crate::audio::{AudioReader, Flow};
use anyhow::Result;
use razor_core::Time;
use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// Fine envelope rate (frames per second).
pub const FINE_RATE: f64 = 1000.0;
const COARSE_DIV: usize = 10;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SyncResult {
    /// Where B starts on A's clock (`A(t + offset) == B(t)`).
    pub offset: Time,
    pub offset_secs: f64,
    /// 0..1. Over ~0.5 is a solid match; under ~0.2 the files probably don't share audio.
    pub confidence: f32,
    /// Correlation coefficient of the envelopes over their overlap at the found offset.
    pub correlation: f32,
}

/// Log-energy envelope of a file's audio at 1 kHz.
#[derive(Clone, Debug, Default)]
pub struct Envelope {
    pub fine: Vec<f32>,
}

impl Envelope {
    /// From mono samples at `rate`.
    pub fn from_samples(samples: &[f32], rate: u32) -> Envelope {
        let mut b = EnvelopeBuilder::new(rate, 1);
        b.push(samples);
        b.finish()
    }
    pub fn duration(&self) -> f64 {
        self.fine.len() as f64 / FINE_RATE
    }
}

pub struct EnvelopeBuilder {
    channels: usize,
    hop: f64,
    pos: f64,
    acc: f64,
    n: usize,
    out: Vec<f32>,
}

impl EnvelopeBuilder {
    pub fn new(rate: u32, channels: u16) -> EnvelopeBuilder {
        EnvelopeBuilder { channels: channels.max(1) as usize, hop: rate as f64 / FINE_RATE, pos: 0.0, acc: 0.0, n: 0, out: Vec::new() }
    }
    pub fn push(&mut self, interleaved: &[f32]) {
        let ch = self.channels;
        for f in interleaved.chunks_exact(ch) {
            let mut p = 0.0f64;
            for &s in f {
                p += (s as f64) * (s as f64);
            }
            self.acc += p;
            self.n += 1;
            self.pos += 1.0;
            if self.pos >= self.hop {
                self.pos -= self.hop;
                self.out.push(((self.acc / (self.n * ch) as f64) + 1e-10).log10() as f32);
                self.acc = 0.0;
                self.n = 0;
            }
        }
    }
    pub fn finish(self) -> Envelope {
        Envelope { fine: self.out }
    }
}

/// Envelope of a media file's audio (first audio stream unless `stream` says otherwise).
pub fn envelope_of(path: impl AsRef<Path>, stream: Option<u32>, cancel: Option<&AtomicBool>) -> Result<Envelope> {
    // 16 kHz is plenty for an energy envelope and keeps the resampler cheap.
    let mut r = AudioReader::open(path, stream, Some(16_000), 1)?;
    let mut b = EnvelopeBuilder::new(16_000, 1);
    r.run(cancel, |s| {
        b.push(s);
        Flow::Continue
    })?;
    Ok(b.finish())
}

/// Sync two files. `max_offset` limits the search (seconds), None searches every overlap.
pub fn sync_files(a: impl AsRef<Path>, b: impl AsRef<Path>, max_offset: Option<f64>, cancel: Option<&AtomicBool>) -> Result<SyncResult> {
    let ea = envelope_of(a, None, cancel)?;
    let eb = envelope_of(b, None, cancel)?;
    Ok(sync_envelopes(&ea, &eb, max_offset))
}

/// Average down by `div` (in the energy domain) and high-pass by subtracting a moving mean.
fn coarse(fine: &[f32], div: usize) -> Vec<f32> {
    let c: Vec<f32> = fine
        .chunks(div)
        .map(|ch| {
            let e = ch.iter().map(|&l| 10f64.powf(l as f64)).sum::<f64>() / ch.len() as f64;
            e.log10() as f32
        })
        .collect();
    highpass(&c, 50)
}

/// Subtract a moving average (`half` frames each side), then clip outliers to 3 sigma.
fn highpass(v: &[f32], half: usize) -> Vec<f32> {
    let n = v.len();
    if n == 0 {
        return Vec::new();
    }
    let mut pre = vec![0.0f64; n + 1];
    for i in 0..n {
        pre[i + 1] = pre[i] + v[i] as f64;
    }
    let mut out: Vec<f32> = (0..n)
        .map(|i| {
            let a = i.saturating_sub(half);
            let b = (i + half + 1).min(n);
            (v[i] as f64 - (pre[b] - pre[a]) / (b - a) as f64) as f32
        })
        .collect();
    let sd = (out.iter().map(|x| (x * x) as f64).sum::<f64>() / n as f64).sqrt() as f32;
    if sd > 0.0 {
        for x in out.iter_mut() {
            *x = x.clamp(-3.0 * sd, 3.0 * sd);
        }
    }
    out
}

/// Pearson correlation of a[i + lag] against b[i] over their overlap.
fn pearson_at(a: &[f32], b: &[f32], lag: i64) -> f32 {
    let (mut sa, mut sb, mut saa, mut sbb, mut sab, mut n) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64, 0usize);
    let start = (-lag).max(0) as usize;
    for i in start..b.len() {
        let j = i as i64 + lag;
        if j < 0 {
            continue;
        }
        let j = j as usize;
        if j >= a.len() {
            break;
        }
        let (x, y) = (a[j] as f64, b[i] as f64);
        sa += x;
        sb += y;
        saa += x * x;
        sbb += y * y;
        sab += x * y;
        n += 1;
    }
    if n < 2 {
        return 0.0;
    }
    let nf = n as f64;
    let cov = sab - sa * sb / nf;
    let va = saa - sa * sa / nf;
    let vb = sbb - sb * sb / nf;
    if va <= 0.0 || vb <= 0.0 { 0.0 } else { (cov / (va * vb).sqrt()) as f32 }
}

/// Raw cross-correlation c[lag] = sum a[i + lag] b[i] for every lag in [-(len b - 1), len a - 1].
/// Returns (values, index of lag 0).
fn xcorr(a: &[f32], b: &[f32]) -> (Vec<f32>, usize) {
    let n = (a.len() + b.len()).next_power_of_two();
    let mut planner = FftPlanner::<f32>::new();
    let f = planner.plan_fft_forward(n);
    let inv = planner.plan_fft_inverse(n);
    let mut fa: Vec<Complex<f32>> = (0..n).map(|i| Complex::new(*a.get(i).unwrap_or(&0.0), 0.0)).collect();
    let mut fb: Vec<Complex<f32>> = (0..n).map(|i| Complex::new(*b.get(i).unwrap_or(&0.0), 0.0)).collect();
    f.process(&mut fa);
    f.process(&mut fb);
    for (x, y) in fa.iter_mut().zip(&fb) {
        *x *= y.conj();
    }
    inv.process(&mut fa);
    // fa[k] = sum a[i + k] b[i] for k >= 0, negative lags wrap to the end.
    let neg = b.len() - 1;
    let mut out = Vec::with_capacity(neg + a.len());
    for k in (1..=neg).rev() {
        out.push(fa[n - k].re / n as f32);
    }
    for k in 0..a.len() {
        out.push(fa[k].re / n as f32);
    }
    (out, neg)
}

pub fn sync_envelopes(a: &Envelope, b: &Envelope, max_offset: Option<f64>) -> SyncResult {
    let none = SyncResult { offset: Time::ZERO, offset_secs: 0.0, confidence: 0.0, correlation: 0.0 };
    if a.fine.len() < 200 || b.fine.len() < 200 {
        return none;
    }
    let ca = coarse(&a.fine, COARSE_DIV);
    let cb = coarse(&b.fine, COARSE_DIV);
    let cr = FINE_RATE / COARSE_DIV as f64;
    let (c, zero) = xcorr(&ca, &cb);
    // Normalise by overlap length so long overlaps don't win just by being long, but require
    // a few seconds of overlap so edge lags with tiny overlaps can't win by chance.
    let min_overlap = (cr * 3.0).min(ca.len().min(cb.len()) as f64 * 0.5) as i64;
    let max_lag = max_offset.map(|m| (m * cr).ceil() as i64);
    let mut scored: Vec<(i64, f32)> = Vec::with_capacity(c.len());
    for (idx, &v) in c.iter().enumerate() {
        let lag = idx as i64 - zero as i64;
        if let Some(m) = max_lag {
            if lag.abs() > m {
                continue;
            }
        }
        let overlap = (ca.len() as i64).min(cb.len() as i64 + lag) - lag.max(0);
        if overlap < min_overlap {
            continue;
        }
        scored.push((lag, v / overlap as f32));
    }
    let Some(&(best_lag, best_v)) = scored.iter().max_by(|x, y| x.1.total_cmp(&y.1)) else { return none };
    // Second-best peak at least 0.5 s away, for the confidence.
    let guard = (cr * 0.5) as i64;
    let second = scored.iter().filter(|(l, _)| (l - best_lag).abs() > guard).map(|x| x.1).fold(f32::MIN, f32::max);
    let corr = pearson_at(&ca, &cb, best_lag);

    // Fine search on the 1 kHz envelopes, high-passed the same way.
    let fa = highpass(&a.fine, 500);
    let fb = highpass(&b.fine, 500);
    let center = best_lag * COARSE_DIV as i64;
    let span = 2 * COARSE_DIV as i64;
    let mut fine: Vec<(i64, f32)> = ((center - span)..=(center + span)).map(|l| (l, pearson_at(&fa, &fb, l))).collect();
    fine.sort_by_key(|x| x.0);
    let (bi, _) = fine.iter().enumerate().max_by(|x, y| x.1.1.total_cmp(&y.1.1)).unwrap();
    let mut lag = fine[bi].0 as f64;
    if bi > 0 && bi + 1 < fine.len() {
        let (y0, y1, y2) = (fine[bi - 1].1 as f64, fine[bi].1 as f64, fine[bi + 1].1 as f64);
        let d = y0 - 2.0 * y1 + y2;
        if d.abs() > 1e-12 {
            lag += (0.5 * (y0 - y2) / d).clamp(-0.5, 0.5);
        }
    }
    let offset_secs = lag / FINE_RATE;
    let distinct = if best_v > 0.0 && second > f32::MIN { ((best_v - second.max(0.0)) / best_v).clamp(0.0, 1.0) } else { 1.0 };
    let confidence = (corr.max(0.0) * (0.5 + distinct)).clamp(0.0, 1.0);
    SyncResult { offset: Time::from_secs(offset_secs), offset_secs, confidence, correlation: corr }
}

/// Multicam angle offsets (`Angle.offset`, "angle source time = multicam time + offset") for
/// angles synced against the first angle, which defines the multicam clock and gets 0.
/// `results[i]` is `sync(angle 0, angle i + 1)`.
pub fn angle_offsets(results: &[SyncResult]) -> Vec<Time> {
    let mut out = vec![Time::ZERO];
    // A(t + o) == B(t): multicam time t on A's clock shows B's source at t - o.
    out.extend(results.iter().map(|r| -r.offset));
    // Shift so no angle needs negative source time at multicam 0.
    let min = out.iter().copied().min().unwrap_or(Time::ZERO);
    out.iter().map(|&o| o - min).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, seed: u32) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                (s >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect()
    }

    /// Speech-like: noise with a slow random amplitude envelope (syllables and pauses).
    fn modulated_noise(secs: f64, rate: u32, seed: u32) -> Vec<f32> {
        let n = (secs * rate as f64) as usize;
        let mut s = noise(n, seed);
        let env = noise(n / 1600 + 2, seed ^ 0x5555);
        for (i, x) in s.iter_mut().enumerate() {
            let e = env[i / 1600].abs() * 2.0;
            *x *= e * e;
        }
        s
    }

    #[test]
    fn finds_known_offset() {
        let rate = 16_000;
        let src = modulated_noise(40.0, rate, 11);
        let off = 1.234;
        let k = (off * rate as f64) as usize;
        // A has 1.234 s of extra material at the head; B starts at A's 1.234 s.
        let a = src.clone();
        let b: Vec<f32> = src[k..].iter().map(|x| x * 0.5).collect();
        let r = sync_envelopes(&Envelope::from_samples(&a, rate), &Envelope::from_samples(&b, rate), None);
        assert!((r.offset_secs - off).abs() < 0.002, "{r:?}");
        assert!(r.confidence > 0.7, "{r:?}");
        // Swapped: negative offset.
        let r2 = sync_envelopes(&Envelope::from_samples(&b, rate), &Envelope::from_samples(&a, rate), None);
        assert!((r2.offset_secs + off).abs() < 0.002, "{r2:?}");
        let mc = angle_offsets(&[r.clone()]);
        assert_eq!(mc[0], Time::from_secs(off).max(mc[0]));
        assert!((mc[0].secs() - off).abs() < 0.002 && mc[1] == Time::ZERO);
    }

    #[test]
    fn unrelated_audio_is_low_confidence() {
        let rate = 16_000;
        let a = modulated_noise(30.0, rate, 1);
        let b = modulated_noise(30.0, rate, 2);
        let r = sync_envelopes(&Envelope::from_samples(&a, rate), &Envelope::from_samples(&b, rate), None);
        assert!(r.confidence < 0.3, "{r:?}");
    }
}
