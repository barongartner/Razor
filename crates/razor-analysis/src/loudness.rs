//! EBU R128 loudness (ITU-R BS.1770-4): K-weighting, 400 ms momentary and 3 s short-term
//! windows on a 100 ms grid, gated integrated loudness, loudness range (EBU Tech 3342), sample
//! peak and 4x oversampled true peak. Streams: push any amount of interleaved audio, then
//! `finish`. Mono and stereo input (surround should be downmixed to stereo first).

use crate::formats::{LUFS_FLOOR, Loudness};

/// Two cascaded biquads: the BS.1770 high shelf and RLB high-pass, designed for any rate
/// (same formulas as libebur128).
#[derive(Clone, Copy, Default)]
struct KWeight {
    b: [f64; 5],
    a: [f64; 5],
    v: [f64; 5],
}

impl KWeight {
    fn new(rate: f64) -> KWeight {
        let f0 = 1681.974450955533;
        let g = 3.999843853973347;
        let q = 0.7071752369554196;
        let k = (std::f64::consts::PI * f0 / rate).tan();
        let vh = 10f64.powf(g / 20.0);
        let vb = vh.powf(0.4996667741545416);
        let a0 = 1.0 + k / q + k * k;
        let pb = [(vh + vb * k / q + k * k) / a0, 2.0 * (k * k - vh) / a0, (vh - vb * k / q + k * k) / a0];
        let pa = [1.0, 2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0];
        let f0 = 38.13547087602444;
        let q = 0.5003270373238773;
        let k = (std::f64::consts::PI * f0 / rate).tan();
        let rb = [1.0, -2.0, 1.0];
        let d = 1.0 + k / q + k * k;
        let ra = [1.0, 2.0 * (k * k - 1.0) / d, (1.0 - k / q + k * k) / d];
        // Convolve the two second-order sections into one fourth-order filter.
        let b = [
            pb[0] * rb[0],
            pb[0] * rb[1] + pb[1] * rb[0],
            pb[0] * rb[2] + pb[1] * rb[1] + pb[2] * rb[0],
            pb[1] * rb[2] + pb[2] * rb[1],
            pb[2] * rb[2],
        ];
        let a = [
            pa[0] * ra[0],
            pa[0] * ra[1] + pa[1] * ra[0],
            pa[0] * ra[2] + pa[1] * ra[1] + pa[2] * ra[0],
            pa[1] * ra[2] + pa[2] * ra[1],
            pa[2] * ra[2],
        ];
        KWeight { b, a, v: [0.0; 5] }
    }
    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        // Direct form II.
        let v = &mut self.v;
        v[0] = x - self.a[1] * v[1] - self.a[2] * v[2] - self.a[3] * v[3] - self.a[4] * v[4];
        let y = self.b[0] * v[0] + self.b[1] * v[1] + self.b[2] * v[2] + self.b[3] * v[3] + self.b[4] * v[4];
        v[4] = v[3];
        v[3] = v[2];
        v[2] = v[1];
        v[1] = v[0];
        // Flush denormals.
        if v[1].abs() < 1e-30 {
            v[1] = 0.0;
        }
        y
    }
}

const TP_TAPS: usize = 12;
const TP_PHASES: usize = 4;

/// 4x polyphase interpolator for true peak (48-tap Kaiser-windowed sinc).
struct TruePeak {
    coef: [[f64; TP_TAPS]; TP_PHASES],
    hist: Vec<[f64; TP_TAPS]>,
    pos: usize,
    peak: f64,
}

impl TruePeak {
    fn new(channels: usize) -> TruePeak {
        let n = TP_TAPS * TP_PHASES;
        let mut coef = [[0.0; TP_TAPS]; TP_PHASES];
        let beta = 7.0f64;
        let i0 = |x: f64| {
            let (mut s, mut t) = (1.0, 1.0);
            for k in 1..30 {
                t *= (x / 2.0) * (x / 2.0) / (k as f64 * k as f64);
                s += t;
            }
            s
        };
        for i in 0..n {
            let m = i as f64 - (n as f64 - 1.0) / 2.0;
            let x = m / TP_PHASES as f64;
            let sinc = if x.abs() < 1e-12 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
            let r = 2.0 * i as f64 / (n as f64 - 1.0) - 1.0;
            let w = i0(beta * (1.0 - r * r).max(0.0).sqrt()) / i0(beta);
            coef[i % TP_PHASES][i / TP_PHASES] = sinc * w;
        }
        TruePeak { coef, hist: vec![[0.0; TP_TAPS]; channels], pos: 0, peak: 0.0 }
    }
    #[inline]
    fn push(&mut self, ch: usize, x: f64) {
        let h = &mut self.hist[ch];
        h[self.pos] = x;
        for ph in &self.coef {
            let mut acc = 0.0;
            for (k, c) in ph.iter().enumerate() {
                acc += c * h[(self.pos + TP_TAPS - k) % TP_TAPS];
            }
            let a = acc.abs();
            if a > self.peak {
                self.peak = a;
            }
        }
    }
    #[inline]
    fn advance(&mut self) {
        self.pos = (self.pos + 1) % TP_TAPS;
    }
}

pub struct LoudnessMeter {
    rate: u32,
    channels: usize,
    filters: Vec<KWeight>,
    /// Samples per 100 ms sub-block.
    sub_len: usize,
    sub_n: usize,
    sub_acc: Vec<f64>,
    /// Weighted mean-square energy of each finished 100 ms sub-block.
    subs: Vec<f64>,
    sample_peak: f64,
    tp: Option<TruePeak>,
}

fn lufs(energy: f64) -> f64 {
    if energy <= 0.0 { LUFS_FLOOR } else { (-0.691 + 10.0 * energy.log10()).max(LUFS_FLOOR) }
}

impl LoudnessMeter {
    pub fn new(rate: u32, channels: u16) -> LoudnessMeter {
        let channels = channels.max(1) as usize;
        LoudnessMeter {
            rate,
            channels,
            filters: vec![KWeight::new(rate as f64); channels],
            sub_len: (rate as usize / 10).max(1),
            sub_n: 0,
            sub_acc: vec![0.0; channels],
            subs: Vec::new(),
            sample_peak: 0.0,
            // 4x oversampling is what BS.1770 asks for at 48 kHz; at 96 kHz and up the
            // samples are already close enough.
            tp: (rate < 96_000).then(|| TruePeak::new(channels)),
        }
    }

    pub fn push(&mut self, interleaved: &[f32]) {
        let ch = self.channels;
        for frame in interleaved.chunks_exact(ch) {
            for (c, &s) in frame.iter().enumerate() {
                let x = s as f64;
                let a = x.abs();
                if a > self.sample_peak {
                    self.sample_peak = a;
                }
                if let Some(tp) = &mut self.tp {
                    tp.push(c, x);
                }
                let y = self.filters[c].process(x);
                self.sub_acc[c] += y * y;
            }
            if let Some(tp) = &mut self.tp {
                tp.advance();
            }
            self.sub_n += 1;
            if self.sub_n == self.sub_len {
                // Channel weights: 1.0 for L and R (and mono).
                let e: f64 = self.sub_acc.iter().sum::<f64>() / self.sub_len as f64;
                self.subs.push(e);
                self.sub_acc.iter_mut().for_each(|v| *v = 0.0);
                self.sub_n = 0;
            }
        }
    }

    pub fn finish(self) -> Loudness {
        let subs = &self.subs;
        let window = |len: usize| -> Vec<f64> {
            // Energy of the window ending at each sub-block (only full windows count).
            let mut out = Vec::with_capacity(subs.len());
            let mut acc = 0.0;
            for i in 0..subs.len() {
                acc += subs[i];
                if i >= len {
                    acc -= subs[i - len];
                }
                if i + 1 >= len {
                    out.push((acc / len as f64).max(0.0));
                }
            }
            out
        };
        let mom = window(4);
        let st = window(30);
        // Integrated: absolute gate -70 LUFS, then relative gate 10 LU under the gated mean.
        let abs_gate = 10f64.powf((-70.0 + 0.691) / 10.0);
        let gated: Vec<f64> = mom.iter().copied().filter(|&e| e > abs_gate).collect();
        let integrated = if gated.is_empty() {
            LUFS_FLOOR
        } else {
            let mean = gated.iter().sum::<f64>() / gated.len() as f64;
            let rel = mean * 10f64.powf(-10.0 / 10.0);
            let g2: Vec<f64> = gated.iter().copied().filter(|&e| e > rel).collect();
            if g2.is_empty() { LUFS_FLOOR } else { lufs(g2.iter().sum::<f64>() / g2.len() as f64) }
        };
        // Loudness range: short-term values gated at -70 abs and -20 LU relative, then the
        // spread between the 10th and 95th percentile.
        let st_g: Vec<f64> = st.iter().copied().filter(|&e| e > abs_gate).collect();
        let range = if st_g.len() < 2 {
            0.0
        } else {
            let mean = st_g.iter().sum::<f64>() / st_g.len() as f64;
            let rel = mean * 10f64.powf(-20.0 / 10.0);
            let mut l: Vec<f64> = st_g.iter().copied().filter(|&e| e > rel).map(lufs).collect();
            l.sort_by(|a, b| a.total_cmp(b));
            if l.len() < 2 {
                0.0
            } else {
                let p = |q: f64| l[((l.len() - 1) as f64 * q).round() as usize];
                (p(0.95) - p(0.10)).max(0.0)
            }
        };
        let to_db = |a: f64| if a <= 0.0 { LUFS_FLOOR } else { (20.0 * a.log10()).max(LUFS_FLOOR) };
        let round = |v: f64| ((v * 10.0).round() / 10.0) as f32;
        let tp = self.tp.as_ref().map(|t| t.peak.max(self.sample_peak)).unwrap_or(self.sample_peak);
        Loudness {
            version: crate::formats::FORMAT_VERSION,
            integrated,
            range,
            sample_peak_db: to_db(self.sample_peak),
            true_peak_db: to_db(tp),
            max_momentary: mom.iter().copied().map(lufs).fold(LUFS_FLOOR, f64::max),
            max_short_term: st.iter().copied().map(lufs).fold(LUFS_FLOOR, f64::max),
            step: 0.1,
            // Pad the first windows (not yet full) with the floor so index i always ends at
            // (i + 1) * step.
            short_term: std::iter::repeat_n(LUFS_FLOOR as f32, subs.len().min(29)).chain(st.iter().map(|&e| round(lufs(e)))).collect(),
            momentary: std::iter::repeat_n(LUFS_FLOOR as f32, subs.len().min(3)).chain(mom.iter().map(|&e| round(lufs(e)))).collect(),
            duration: (subs.len() * self.sub_len + self.sub_n) as f64 / self.rate as f64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, freq: f64, amp: f64, secs: f64, channels: usize) -> Vec<f32> {
        let n = (rate as f64 * secs) as usize;
        let mut v = Vec::with_capacity(n * channels);
        for i in 0..n {
            let s = (amp * (2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin()) as f32;
            for _ in 0..channels {
                v.push(s);
            }
        }
        v
    }

    #[test]
    fn stereo_1k_sine_at_minus_23() {
        // EBU Tech 3341 case: 1 kHz stereo sine at -23 dBFS reads -23.0 LUFS.
        for rate in [44_100u32, 48_000] {
            let amp = 10f64.powf(-23.0 / 20.0);
            let s = sine(rate, 1000.0, amp, 20.0, 2);
            let mut m = LoudnessMeter::new(rate, 2);
            for c in s.chunks(4096) {
                m.push(c);
            }
            let l = m.finish();
            assert!((l.integrated + 23.0).abs() < 0.1, "{rate}: {}", l.integrated);
            assert!((l.short_term[100] as f64 + 23.0).abs() < 0.15);
            assert!(l.range < 0.2);
            assert!((l.sample_peak_db + 23.0).abs() < 0.05);
            assert!(l.true_peak_db >= l.sample_peak_db - 0.01 && l.true_peak_db < -22.8, "{}", l.true_peak_db);
            assert_eq!(l.short_term.len(), 200);
        }
    }

    #[test]
    fn gating_ignores_silence() {
        // 10 s of -20 dBFS tone then 30 s of silence: silence must not drag it down.
        let rate = 48_000;
        let mut s = sine(rate, 1000.0, 10f64.powf(-20.0 / 20.0), 10.0, 2);
        s.extend(std::iter::repeat_n(0.0f32, rate as usize * 30 * 2));
        let mut m = LoudnessMeter::new(rate, 2);
        m.push(&s);
        let l = m.finish();
        assert!((l.integrated + 20.0).abs() < 0.1, "{}", l.integrated);
        assert_eq!(*l.short_term.last().unwrap() as f64, LUFS_FLOOR);
    }

    #[test]
    fn loudness_range_of_two_levels() {
        // Tech 3342 case: 20 s at -20 dBFS then 20 s at -30 dBFS gives LRA 10 LU.
        let rate = 48_000;
        let mut s = sine(rate, 1000.0, 10f64.powf(-20.0 / 20.0), 20.0, 2);
        s.extend(sine(rate, 1000.0, 10f64.powf(-30.0 / 20.0), 20.0, 2));
        let mut m = LoudnessMeter::new(rate, 2);
        m.push(&s);
        let l = m.finish();
        assert!((l.range - 10.0).abs() < 0.2, "{}", l.range);
    }

    #[test]
    fn true_peak_catches_intersample_peak() {
        // A sine at fs/4 phase-shifted by 45 degrees: every sample sits at 0.707 of the real
        // peak, so sample peak reads -3 dB low and true peak must find it.
        let rate = 48_000;
        let n = rate as usize;
        let s: Vec<f32> = (0..n).map(|i| (0.5 * (std::f64::consts::PI / 2.0 * i as f64 + std::f64::consts::PI / 4.0).sin()) as f32).collect();
        let mut m = LoudnessMeter::new(rate, 1);
        m.push(&s);
        let l = m.finish();
        let want = 20.0 * 0.5f64.log10();
        assert!((l.sample_peak_db - (want - 3.01)).abs() < 0.05, "{}", l.sample_peak_db);
        assert!((l.true_peak_db - want).abs() < 0.3, "{}", l.true_peak_db);
    }
}
