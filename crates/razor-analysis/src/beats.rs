//! Beat detection, all in Rust and light enough to run locally: a spectral-flux onset
//! envelope (100 frames a second), tempo from a harmonic comb over its autocorrelation with a
//! prior around 120 BPM, beat positions by dynamic programming (Ellis 2007, the same tracker
//! librosa uses), then a downbeat guess from which beat of the bar carries the accents.

use crate::formats::{Beats, FORMAT_VERSION};
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

/// Onset envelope frames per second (approximately; the exact rate is `rate / hop`).
pub const ENV_RATE: f64 = 100.0;

/// Streaming spectral-flux onset detector. Push mono or interleaved audio, then `finish`.
pub struct OnsetDetector {
    rate: u32,
    channels: usize,
    win: usize,
    hop: usize,
    pending: Vec<f32>,
    window: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
    buf: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    prev: Vec<f32>,
    cur: Vec<f32>,
    bins: usize,
    bass_bins: usize,
    env: Vec<f32>,
    bass: Vec<f32>,
    frames: u64,
}

impl OnsetDetector {
    pub fn new(rate: u32, channels: u16) -> OnsetDetector {
        let win = if rate > 50_000 { 2048 } else { 1024 };
        let hop = ((rate as f64 / ENV_RATE).round() as usize).max(1);
        let fft = FftPlanner::new().plan_fft_forward(win);
        let scratch = vec![Complex::default(); fft.get_inplace_scratch_len()];
        let window: Vec<f32> = (0..win).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / win as f32).cos()).collect();
        let bin_hz = rate as f64 / win as f64;
        let bins = ((11_000.0 / bin_hz) as usize).min(win / 2);
        let bass_bins = ((180.0 / bin_hz).ceil() as usize).clamp(2, bins);
        OnsetDetector {
            rate,
            channels: channels.max(1) as usize,
            win,
            hop,
            pending: Vec::with_capacity(win + 8192),
            window,
            fft,
            buf: vec![Complex::default(); win],
            scratch,
            prev: vec![0.0; bins],
            cur: vec![0.0; bins],
            bins,
            bass_bins,
            env: Vec::new(),
            bass: Vec::new(),
            frames: 0,
        }
    }

    pub fn push(&mut self, interleaved: &[f32]) {
        let ch = self.channels;
        for frame in interleaved.chunks_exact(ch) {
            let m = frame.iter().sum::<f32>() / ch as f32;
            self.pending.push(m);
            if self.pending.len() == self.win {
                self.analyse();
                self.pending.drain(..self.hop.min(self.win));
            }
        }
        self.frames += (interleaved.len() / ch) as u64;
    }

    fn analyse(&mut self) {
        for i in 0..self.win {
            self.buf[i] = Complex::new(self.pending[i] * self.window[i], 0.0);
        }
        self.fft.process_with_scratch(&mut self.buf, &mut self.scratch);
        let norm = 2.0 / (self.win as f32 * 0.5);
        let (mut flux, mut bass) = (0.0f32, 0.0f32);
        for k in 1..self.bins {
            let mag = self.buf[k].norm() * norm;
            let l = (1.0 + 1000.0 * mag).ln();
            self.cur[k] = l;
            let d = l - self.prev[k];
            if d > 0.0 {
                flux += d;
                if k < self.bass_bins {
                    bass += d;
                }
            }
        }
        std::mem::swap(&mut self.prev, &mut self.cur);
        self.env.push(flux / self.bins as f32);
        self.bass.push(bass / self.bass_bins as f32);
    }

    /// Exact envelope frame rate.
    pub fn env_rate(&self) -> f64 {
        self.rate as f64 / self.hop as f64
    }

    /// Media time of envelope frame `n`. A transient shows up in the flux when it enters the
    /// window, so frame n reports the hop it entered in, measured from the window's far end.
    fn frame_time(&self, n: f64) -> f64 {
        (n * self.hop as f64 + self.win as f64 - self.hop as f64 * 1.5) / self.rate as f64
    }

    pub fn finish(self) -> Beats {
        let duration = self.frames as f64 / self.rate as f64;
        let fr = self.env_rate();
        let to_time = |n: f64| self.frame_time(n);
        analyse_envelope(&self.env, &self.bass, fr, duration, &to_time)
    }
}

fn mean(v: &[f32]) -> f32 {
    if v.is_empty() { 0.0 } else { v.iter().sum::<f32>() / v.len() as f32 }
}

fn std_dev(v: &[f32]) -> f32 {
    let m = mean(v);
    (v.iter().map(|x| (x - m) * (x - m)).sum::<f32>() / v.len().max(1) as f32).sqrt()
}

/// Subtract a moving average (about `half` frames each side) and clip at 0: keeps the hits,
/// drops slow loudness changes.
fn detrend(v: &[f32], half: usize) -> Vec<f32> {
    let n = v.len();
    let mut pre = vec![0.0f64; n + 1];
    for i in 0..n {
        pre[i + 1] = pre[i] + v[i] as f64;
    }
    (0..n)
        .map(|i| {
            let a = i.saturating_sub(half);
            let b = (i + half + 1).min(n);
            let m = (pre[b] - pre[a]) / (b - a) as f64;
            (v[i] as f64 - m).max(0.0) as f32
        })
        .collect()
}

/// Autocorrelation r[0..max_lag] via FFT.
fn autocorr(v: &[f32], max_lag: usize) -> Vec<f32> {
    let n = (v.len() * 2).next_power_of_two();
    let mut planner = FftPlanner::<f32>::new();
    let f = planner.plan_fft_forward(n);
    let inv = planner.plan_fft_inverse(n);
    let m = mean(v);
    let mut buf: Vec<Complex<f32>> = (0..n).map(|i| Complex::new(if i < v.len() { v[i] - m } else { 0.0 }, 0.0)).collect();
    f.process(&mut buf);
    for c in buf.iter_mut() {
        *c = Complex::new(c.norm_sqr(), 0.0);
    }
    inv.process(&mut buf);
    (0..max_lag.min(v.len())).map(|l| buf[l].re / n as f32).collect()
}

fn interp(r: &[f32], x: f64) -> f32 {
    let i = x.floor() as usize;
    if i + 1 >= r.len() {
        return 0.0;
    }
    let k = (x - i as f64) as f32;
    r[i] * (1.0 - k) + r[i + 1] * k
}

/// Best tempo (BPM) and its normalized autocorrelation strength.
pub fn estimate_tempo(onset: &[f32], fr: f64) -> (f64, f32) {
    let max_lag = (fr * 60.0 / 40.0 * 4.0) as usize + 4;
    // Spread each one-frame onset peak over a few frames first, so a beat period that isn't a
    // whole number of frames (174 BPM is 34.5) still correlates fully at its fractional lag.
    let n = onset.len();
    let smooth: Vec<f32> = (0..n)
        .map(|i| {
            let w = [1.0f32, 2.0, 3.0, 2.0, 1.0];
            let mut s = 0.0;
            for (k, wk) in w.iter().enumerate() {
                let j = i as i64 + k as i64 - 2;
                if j >= 0 && (j as usize) < n {
                    s += wk * onset[j as usize];
                }
            }
            s / 9.0
        })
        .collect();
    let r = autocorr(&smooth, max_lag);
    if r.is_empty() || r[0] <= 0.0 {
        return (120.0, 0.0);
    }
    let r0 = r[0];
    let mut best = (120.0, f32::MIN, 0.0f32);
    let mut bpm = 50.0;
    while bpm <= 220.0 {
        let lag = fr * 60.0 / bpm;
        let s = interp(&r, lag) + 0.5 * interp(&r, 2.0 * lag) + 0.25 * interp(&r, 3.0 * lag) + 0.25 * interp(&r, 4.0 * lag);
        let prior = (-0.5 * ((bpm / 120.0f64).log2() / 0.9).powi(2)).exp() as f32;
        let score = s / r0 * prior;
        if score > best.1 {
            best = (bpm, score, interp(&r, lag) / r0);
        }
        bpm += 0.05;
    }
    // Octave check: when the half-beat lag is about as periodic as the beat itself, there are
    // hits between the beats as strong as on them, so the real pulse is twice as fast (drum
    // and bass at 174 otherwise reads as 87 because of the accent every bar).
    let lag = fr * 60.0 / best.0;
    let half = interp(&r, lag / 2.0);
    if best.0 * 2.0 <= 200.0 && half >= 0.8 * interp(&r, lag) && half > 0.0 {
        return (best.0 * 2.0, (half / r0).clamp(0.0, 1.0));
    }
    (best.0, best.2.clamp(0.0, 1.0))
}

/// Ellis dynamic-programming beat tracker. Returns beat frame indices (fractional, refined to
/// the onset peak).
pub fn track_beats(onset: &[f32], period: f64) -> Vec<f64> {
    let n = onset.len();
    if n < 4 || period < 2.0 {
        return Vec::new();
    }
    let sd = std_dev(onset).max(1e-9);
    let o: Vec<f32> = onset.iter().map(|x| x / sd).collect();
    let tight = 100.0f32;
    let mut score = vec![0.0f32; n];
    let mut back = vec![usize::MAX; n];
    let lo = (period * 2.0).round() as usize;
    let hi = (period / 2.0).round().max(1.0) as usize;
    for t in 0..n {
        let mut best = 0.0f32;
        let mut arg = usize::MAX;
        if t >= hi {
            let from = t.saturating_sub(lo);
            for tau in from..=t - hi {
                let x = ((t - tau) as f64 / period).ln() as f32;
                let s = score[tau] - tight * x * x;
                if arg == usize::MAX || s > best {
                    best = s;
                    arg = tau;
                }
            }
        }
        score[t] = o[t] + if arg == usize::MAX { 0.0 } else { best.max(0.0) };
        back[t] = if arg != usize::MAX && best > 0.0 { arg } else { usize::MAX };
    }
    // Last beat: best score in the final period.
    let tail = (period.ceil() as usize).min(n);
    let mut t = (n - tail..n).max_by(|&a, &b| score[a].total_cmp(&score[b])).unwrap();
    let mut beats = vec![t];
    while back[t] != usize::MAX {
        t = back[t];
        beats.push(t);
    }
    beats.reverse();
    // Trim weak beats at both ends (fade-ins, silence after the song).
    let at: Vec<f32> = beats.iter().map(|&b| o[b]).collect();
    let rms = (at.iter().map(|x| x * x).sum::<f32>() / at.len().max(1) as f32).sqrt();
    let keep = |b: &usize| o[*b] >= 0.5 * rms;
    let first = beats.iter().position(keep).unwrap_or(0);
    let last = beats.iter().rposition(keep).unwrap_or(beats.len().saturating_sub(1));
    let beats = &beats[first..=last.max(first)];
    // Sub-frame refinement: parabola through the onset peak within +-2 frames.
    beats
        .iter()
        .map(|&b| {
            let a = b.saturating_sub(2);
            let e = (b + 2).min(n - 1);
            let p = (a..=e).max_by(|&x, &y| onset[x].total_cmp(&onset[y])).unwrap();
            if p == 0 || p + 1 >= n {
                return p as f64;
            }
            let (y0, y1, y2) = (onset[p - 1] as f64, onset[p] as f64, onset[p + 1] as f64);
            let d = y0 - 2.0 * y1 + y2;
            if d.abs() < 1e-12 { p as f64 } else { p as f64 + (0.5 * (y0 - y2) / d).clamp(-0.5, 0.5) }
        })
        .collect()
}

/// Onset peaks: local maxima clearly above their neighbourhood, at least 50 ms apart.
pub fn pick_onsets(onset: &[f32], fr: f64) -> Vec<usize> {
    let n = onset.len();
    let sd = std_dev(onset).max(1e-9);
    let w = (fr * 0.03).round().max(1.0) as usize;
    let avg = (fr * 0.1).round() as usize;
    let min_gap = (fr * 0.05).round() as usize;
    let mut out: Vec<usize> = Vec::new();
    for i in 0..n {
        let a = i.saturating_sub(w);
        let b = (i + w + 1).min(n);
        if onset[i] <= 0.0 || (a..b).any(|j| onset[j] > onset[i]) {
            continue;
        }
        let ma = mean(&onset[i.saturating_sub(avg)..(i + avg + 1).min(n)]);
        if onset[i] < ma + 0.5 * sd {
            continue;
        }
        if let Some(&l) = out.last() {
            if i - l < min_gap {
                continue;
            }
        }
        out.push(i);
    }
    out
}

fn analyse_envelope(env: &[f32], bass: &[f32], fr: f64, duration: f64, to_time: &dyn Fn(f64) -> f64) -> Beats {
    let empty = Beats { version: FORMAT_VERSION, bpm: 0.0, confidence: 0.0, beats_per_bar: 4, duration, ..Default::default() };
    if env.len() < (fr * 2.0) as usize {
        return empty;
    }
    let half = (fr * 0.1) as usize;
    let o = detrend(env, half);
    let ob = detrend(bass, half);
    let (bpm0, strength) = estimate_tempo(&o, fr);
    let period = fr * 60.0 / bpm0;
    let frames = track_beats(&o, period);
    // Final tempo from the tracked beats (least squares slope of time against index).
    let bpm = if frames.len() >= 4 {
        let n = frames.len() as f64;
        let mx = (n - 1.0) / 2.0;
        let my = frames.iter().sum::<f64>() / n;
        let (mut sxy, mut sxx) = (0.0, 0.0);
        for (i, f) in frames.iter().enumerate() {
            sxy += (i as f64 - mx) * (f - my);
            sxx += (i as f64 - mx) * (i as f64 - mx);
        }
        let slope = sxy / sxx;
        if slope > 0.0 { fr * 60.0 / slope } else { bpm0 }
    } else {
        bpm0
    };
    // Downbeats: which position in a bar of 4 (or 3) carries the accents, mostly in the bass.
    let sd_o = std_dev(&o).max(1e-9);
    let sd_b = std_dev(&ob).max(1e-9);
    let accent: Vec<f32> = frames
        .iter()
        .map(|&f| {
            let i = (f.round() as usize).min(o.len() - 1);
            let a = i.saturating_sub(2);
            let b = (i + 3).min(o.len());
            let pk = |v: &[f32]| v[a..b].iter().copied().fold(0.0f32, f32::max);
            pk(&o) / sd_o + 1.5 * pk(&ob) / sd_b
        })
        .collect();
    let phase = |m: usize| -> (usize, f32) {
        let all = mean(&accent).max(1e-9);
        (0..m)
            .map(|k| {
                let v: Vec<f32> = accent.iter().skip(k).step_by(m).copied().collect();
                (k, mean(&v) / all)
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap_or((0, 1.0))
    };
    let (k4, c4) = phase(4);
    let (k3, c3) = phase(3);
    let (bpb, k) = if accent.len() >= 9 && c3 > c4 + 0.15 { (3u32, k3) } else { (4u32, k4) };
    let beats: Vec<f64> = frames.iter().map(|&f| round_ms(to_time(f))).collect();
    let downbeats: Vec<f64> = beats.iter().skip(k).step_by(bpb as usize).copied().collect();
    let onsets: Vec<f64> = pick_onsets(&o, fr).into_iter().map(|i| round_ms(to_time(i as f64))).collect();
    Beats {
        version: FORMAT_VERSION,
        bpm: (bpm * 100.0).round() / 100.0,
        confidence: (strength * 2.0).clamp(0.0, 1.0),
        beats_per_bar: bpb,
        beats,
        downbeats,
        onsets,
        duration,
    }
}

fn round_ms(t: f64) -> f64 {
    (t.max(0.0) * 1000.0).round() / 1000.0
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A click track: short decaying noise bursts on every beat, the first of each bar louder
    /// and with a low thump.
    pub fn click_track(rate: u32, bpm: f64, secs: f64, offset: f64) -> (Vec<f32>, Vec<f64>) {
        let n = (rate as f64 * secs) as usize;
        let mut s = vec![0.0f32; n];
        let mut seed = 7u32;
        let mut rnd = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        };
        let mut times = Vec::new();
        let mut i = 0;
        loop {
            let t = offset + i as f64 * 60.0 / bpm;
            if t >= secs - 0.2 {
                break;
            }
            times.push(t);
            let start = (t * rate as f64).round() as usize;
            let accent = i % 4 == 0;
            let amp = if accent { 0.8 } else { 0.4 };
            for j in 0..(rate as usize / 25) {
                let env = (-(j as f32) / (rate as f32 * 0.006)).exp();
                let mut v = amp * env * rnd();
                if accent {
                    v += 0.6 * (-(j as f32) / (rate as f32 * 0.03)).exp() * (2.0 * std::f32::consts::PI * 60.0 * j as f32 / rate as f32).sin();
                }
                if start + j < n {
                    s[start + j] += v;
                }
            }
            i += 1;
        }
        (s, times)
    }

    #[test]
    fn click_track_tempo_beats_downbeats() {
        for (bpm, rate) in [(128.0, 44_100u32), (93.0, 48_000), (174.0, 48_000)] {
            let (s, truth) = click_track(rate, bpm, 30.0, 0.37);
            let mut d = OnsetDetector::new(rate, 1);
            for c in s.chunks(1000) {
                d.push(c);
            }
            let b = d.finish();
            assert!((b.bpm - bpm).abs() < 0.5, "bpm {} want {bpm}", b.bpm);
            assert!(b.confidence > 0.5, "confidence {}", b.confidence);
            assert!(b.beats.len() + 2 >= truth.len(), "{} beats of {}", b.beats.len(), truth.len());
            let mut worst = 0.0f64;
            for &t in &b.beats {
                let d = truth.iter().map(|x| (x - t).abs()).fold(f64::MAX, f64::min);
                worst = worst.max(d);
            }
            assert!(worst < 0.015, "{bpm}: beat off by {worst}");
            assert_eq!(b.beats_per_bar, 4);
            for &db in &b.downbeats {
                let i = truth.iter().position(|x| (x - db).abs() < 0.02).expect("downbeat on a click");
                assert_eq!(i % 4, 0, "{bpm}: downbeat on beat {i}");
            }
            assert!(b.onsets.len() + 2 >= truth.len());
        }
    }

    #[test]
    fn noise_has_low_confidence() {
        let rate = 22_050;
        let mut seed = 3u32;
        let s: Vec<f32> = (0..rate * 20)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.3
            })
            .collect();
        let mut d = OnsetDetector::new(rate, 1);
        d.push(&s);
        let b = d.finish();
        assert!(b.confidence < 0.3, "{}", b.confidence);
    }
}
