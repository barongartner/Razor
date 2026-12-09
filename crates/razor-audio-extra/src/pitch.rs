//! Pitch shift without changing speed: a phase vocoder (STFT, Hann, 75% overlap) that
//! estimates each bin's true frequency from its phase advance, moves it to `ratio` times the
//! frequency and resynthesizes with accumulated phase.
//!
//! Formant preservation: each frame's spectral envelope is estimated by cepstral smoothing
//! (log spectrum, keep the low quefrencies), the frame is flattened by it before the shift,
//! and the original envelope is put back after, so vowels and the size of a voice stay put
//! while the pitch moves.
//!
//! Latency is one FFT frame (2048 samples at 44.1/48 kHz, 4096 above), reported to the mixer.

use crate::util::*;
use razor_core::EffectInstance;
use rustfft::{Fft, FftPlanner, num_complex::Complex};
use std::f32::consts::PI;
use std::sync::Arc;

const TWO_PI: f32 = 2.0 * PI;

#[inline]
fn wrap(x: f32) -> f32 {
    x - TWO_PI * (x / TWO_PI).round()
}

struct Chan {
    in_fifo: Vec<f32>,
    acc: Vec<f32>,
    out: Vec<f32>,
    last_phase: Vec<f32>,
    sum_phase: Vec<f32>,
    dry: DelayLine,
}

pub struct PitchShift {
    n: usize,
    hop: usize,
    ch: usize,
    rover: usize,
    fwd: Arc<dyn Fft<f32>>,
    inv: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    work: Vec<Complex<f32>>,
    cep: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    ana_mag: Vec<f32>,
    ana_freq: Vec<f32>,
    syn_mag: Vec<f32>,
    syn_freq: Vec<f32>,
    env: Vec<f32>,
    /// Cepstral lifter length in samples (about 1.7 ms: below the period of any voice).
    lifter: usize,
    chans: Vec<Chan>,
    ratio: f32,
    formant: bool,
    mix_prev: f32,
    mix_fresh: bool,
}

impl PitchShift {
    pub fn new(rate: f64, ch: usize) -> PitchShift {
        let n = if rate > 50000.0 { 4096 } else { 2048 };
        let hop = n / 4;
        let mut planner = FftPlanner::<f32>::new();
        let fwd = planner.plan_fft_forward(n);
        let inv = planner.plan_fft_inverse(n);
        let scratch_len = fwd
            .get_inplace_scratch_len()
            .max(inv.get_inplace_scratch_len());
        let half = n / 2 + 1;
        let window = (0..n)
            .map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()) as f32)
            .collect();
        let chans = (0..ch)
            .map(|_| Chan {
                in_fifo: vec![0.0; n],
                acc: vec![0.0; n],
                out: vec![0.0; hop],
                last_phase: vec![0.0; half],
                sum_phase: vec![0.0; half],
                dry: DelayLine::new(n + 1),
            })
            .collect();
        PitchShift {
            n,
            hop,
            ch,
            rover: n - hop,
            fwd,
            inv,
            window,
            work: vec![Complex::new(0.0, 0.0); n],
            cep: vec![Complex::new(0.0, 0.0); n],
            scratch: vec![Complex::new(0.0, 0.0); scratch_len],
            ana_mag: vec![0.0; half],
            ana_freq: vec![0.0; half],
            syn_mag: vec![0.0; half],
            syn_freq: vec![0.0; half],
            env: vec![1.0; half],
            lifter: ((rate * 0.0017) as usize).clamp(16, n / 8),
            chans,
            ratio: 1.0,
            formant: true,
            mix_prev: 1.0,
            mix_fresh: true,
        }
    }

    /// Spectral envelope of `self.ana_mag` into `self.env` (cepstral smoothing).
    fn envelope(&mut self) {
        let n = self.n;
        let half = n / 2;
        for k in 0..=half {
            let l = (self.ana_mag[k] + 1e-9).ln();
            self.cep[k] = Complex::new(l, 0.0);
            if k > 0 && k < half {
                self.cep[n - k] = Complex::new(l, 0.0);
            }
        }
        self.inv
            .process_with_scratch(&mut self.cep, &mut self.scratch);
        let q = self.lifter;
        let inv_n = 1.0 / n as f32;
        for (i, c) in self.cep.iter_mut().enumerate() {
            *c = if i < q || i > n - q {
                Complex::new(c.re * inv_n, 0.0)
            } else {
                Complex::new(0.0, 0.0)
            };
        }
        self.fwd
            .process_with_scratch(&mut self.cep, &mut self.scratch);
        let mut top = 0.0f32;
        for k in 0..=half {
            self.env[k] = self.cep[k].re.exp();
            top = top.max(self.env[k]);
        }
        // Floor at -60 dB under the loudest formant so near-empty bins aren't blown up.
        let floor = (top * 1e-3).max(1e-9);
        for v in self.env[..=half].iter_mut() {
            *v = v.max(floor);
        }
    }

    fn frame(&mut self, c: usize) {
        let n = self.n;
        let hop = self.hop;
        let half = n / 2;
        let ratio = self.ratio;
        let scale = 1.0 / (n as f32 * 1.5);
        if ratio == 1.0 {
            // Exact pass-through with the same latency and overlap-add as the shifted path.
            let ch = &mut self.chans[c];
            for i in 0..n {
                let w = self.window[i];
                ch.acc[i] += ch.in_fifo[i] * w * w * (1.0 / 1.5);
            }
        } else {
            let expct = TWO_PI * hop as f32 / n as f32;
            let to_bins = n as f32 / (TWO_PI * hop as f32);
            {
                let ch = &self.chans[c];
                for i in 0..n {
                    self.work[i] = Complex::new(ch.in_fifo[i] * self.window[i], 0.0);
                }
            }
            self.fwd
                .process_with_scratch(&mut self.work, &mut self.scratch);
            {
                let ch = &mut self.chans[c];
                for k in 0..=half {
                    let z = self.work[k];
                    let ph = z.im.atan2(z.re);
                    let d = wrap(ph - ch.last_phase[k] - k as f32 * expct);
                    ch.last_phase[k] = ph;
                    self.ana_mag[k] = z.norm();
                    self.ana_freq[k] = k as f32 + d * to_bins;
                }
            }
            if self.formant {
                self.envelope();
                for k in 0..=half {
                    self.ana_mag[k] /= self.env[k];
                }
            }
            self.syn_mag.fill(0.0);
            self.syn_freq.fill(0.0);
            for k in 0..=half {
                let j = (k as f32 * ratio).round() as usize;
                if j <= half {
                    // Keep the strongest contributor's frequency where bins pile up.
                    if self.ana_mag[k] >= self.syn_mag[j] {
                        self.syn_freq[j] = self.ana_freq[k] * ratio;
                    }
                    self.syn_mag[j] += self.ana_mag[k];
                }
            }
            if self.formant {
                for k in 0..=half {
                    self.syn_mag[k] *= self.env[k];
                }
            }
            let ch = &mut self.chans[c];
            for k in 0..=half {
                let d = (self.syn_freq[k] - k as f32) / to_bins + k as f32 * expct;
                ch.sum_phase[k] = wrap(ch.sum_phase[k] + d);
                let (s, co) = ch.sum_phase[k].sin_cos();
                let m = self.syn_mag[k];
                self.work[k] = Complex::new(m * co, m * s);
            }
            self.work[0].im = 0.0;
            self.work[half].im = 0.0;
            for k in 1..half {
                self.work[n - k] = self.work[k].conj();
            }
            self.inv
                .process_with_scratch(&mut self.work, &mut self.scratch);
            for i in 0..n {
                ch.acc[i] += self.work[i].re * self.window[i] * scale;
            }
        }
        let ch = &mut self.chans[c];
        ch.out.copy_from_slice(&ch.acc[..hop]);
        ch.acc.copy_within(hop.., 0);
        ch.acc[n - hop..].fill(0.0);
        ch.in_fifo.copy_within(hop.., 0);
    }
}

impl Processor for PitchShift {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let semis = pf(e, "semitones", ctx.t, 0.0) + pf(e, "cents", ctx.t, 0.0) / 100.0;
        self.ratio = if semis.abs() < 1e-6 {
            1.0
        } else {
            2f64.powf(semis.clamp(-36.0, 36.0) / 12.0) as f32
        };
        self.formant = pb(e, "formant", true);
        let mix = (pf(e, "mix", ctx.t, 100.0) / 100.0).clamp(0.0, 1.0) as f32;
        let n = self.n;
        let lat = n - self.hop;
        let ch = chans(buf, self.ch);
        let frames = buf.frames;
        // Mix glides linearly across the block from where the last block ended.
        let m0 = if self.mix_fresh { mix } else { self.mix_prev };
        self.mix_fresh = false;
        self.mix_prev = mix;
        let dm = (mix - m0) / frames.max(1) as f32;
        let mut i = 0;
        while i < frames {
            // Run up to the next frame boundary for every channel, then process the frame.
            let take = (n - self.rover).min(frames - i);
            let r0 = self.rover;
            for c in 0..ch {
                let chn = &mut self.chans[c];
                let data = buf.ch_mut(c);
                for j in 0..take {
                    let x = data[i + j];
                    chn.in_fifo[r0 + j] = x;
                    chn.dry.push(x);
                    let wet = chn.out[r0 + j - lat];
                    let dry = chn.dry.tap(n);
                    let m = m0 + dm * (i + j + 1) as f32;
                    data[i + j] = dry + (wet - dry) * m;
                }
            }
            self.rover += take;
            i += take;
            if self.rover >= n {
                self.rover = lat;
                for c in 0..ch {
                    self.frame(c);
                }
            }
        }
    }
    fn reset(&mut self) {
        for c in self.chans.iter_mut() {
            c.in_fifo.fill(0.0);
            c.acc.fill(0.0);
            c.out.fill(0.0);
            c.last_phase.fill(0.0);
            c.sum_phase.fill(0.0);
            c.dry.clear();
        }
        self.rover = self.n - self.hop;
        self.mix_fresh = true;
    }
    fn latency(&self) -> usize {
        self.n
    }
}

#[cfg(test)]
mod tests {
    use crate::util::testing::*;
    use razor_core::Value;

    #[test]
    fn moves_the_fft_peak_by_the_ratio() {
        // A pure sine has no formants (its envelope is the sine itself), so this is the plain
        // vocoder; the formant path is checked on a voice-like source below.
        for semis in [12.0, 7.0, -5.0, -12.0, 3.0, 0.5] {
            let mut e = inst("razor.audio.pitch_shift");
            setf(&mut e, "semitones", semis);
            set(&mut e, "formant", Value::Bool(false));
            let y = run_id(&e, &[sine(440.0, 0.5, 48000 * 2)]);
            let want = 440.0 * 2f64.powf(semis / 12.0);
            let got = peak_freq(&y[0][16384..], 65536);
            assert!(
                (got - want).abs() < want * 0.002,
                "{semis} st: {got} Hz, want {want}"
            );
        }
    }

    #[test]
    fn zero_shift_is_a_pure_delay() {
        let e = inst("razor.audio.pitch_shift");
        let x = noise(20000, 0.5, 4);
        let mut p = crate::make("razor.audio.pitch_shift", RATE, 1, 512).unwrap();
        let lat = p.latency();
        let y = run(p.as_mut(), &e, &[x.clone()], 300);
        for i in lat + 2048..20000 {
            assert!(
                (y[0][i] - x[i - lat]).abs() < 1e-5,
                "sample {i}: {} vs {}",
                y[0][i],
                x[i - lat]
            );
        }
    }

    /// Frequency of the strongest smoothed-spectrum region between 400 and 3000 Hz.
    fn envelope_peak(x: &[f32]) -> f64 {
        let n = 8192;
        let s = welch_db(x, n);
        let bw = RATE / n as f64;
        let w = (400.0 / bw) as usize;
        let lin: Vec<f64> = s.iter().map(|d| 10f64.powf(d / 10.0)).collect();
        let mut best = (0.0, 0.0);
        let mut k = (400.0 / bw) as usize;
        while (k as f64) * bw < 3000.0 {
            let e: f64 = lin[k - w / 2..k + w / 2].iter().sum();
            if e > best.1 {
                best = (k as f64 * bw, e);
            }
            k += 1;
        }
        best.0
    }

    #[test]
    fn formants_stay_put_when_preserved() {
        // A buzzy 140 Hz voice-like source with one strong resonance at 1 kHz.
        use crate::util::{BiquadState, Coefs, FilterKind};
        let c = Coefs::new(FilterKind::Bell, 1000.0, 3.0, 24.0, RATE);
        let mut st = BiquadState::default();
        let src: Vec<f32> = (0..48000 * 3)
            .map(|i| (((i as f64 * 140.0 / RATE) % 1.0) * 2.0 - 1.0) as f32 * 0.05)
            .map(|v| st.tick(&c, v as f64) as f32)
            .collect();
        let before = envelope_peak(&src[9600..]);
        assert!(
            (before - 1000.0).abs() < 120.0,
            "source resonance at {before}"
        );
        for (formant, want) in [(true, 1000.0), (false, 1000.0 * 2f64.powf(5.0 / 12.0))] {
            let mut e = inst("razor.audio.pitch_shift");
            setf(&mut e, "semitones", 5.0);
            set(&mut e, "formant", Value::Bool(formant));
            let y = run_id(&e, &[src.clone()]);
            let got = envelope_peak(&y[0][9600..]);
            assert!(
                (got - want).abs() < want * 0.12,
                "formant={formant}: resonance at {got}, want {want}"
            );
            // The pitch (fundamental) moves either way: the only harmonic within 30% of 140 * r.
            let f0 = 140.0 * 2f64.powf(5.0 / 12.0);
            let (bw, m) = spectrum(&y[0][9600..], 65536);
            let (lo, hi) = ((f0 * 0.7 / bw) as usize, (f0 * 1.3 / bw) as usize);
            let k = (lo..hi)
                .max_by(|a, b| m[*a].partial_cmp(&m[*b]).unwrap())
                .unwrap();
            assert!(
                (k as f64 * bw - f0).abs() < f0 * 0.01,
                "formant={formant}: fundamental at {} want {f0}",
                k as f64 * bw
            );
        }
    }
}
