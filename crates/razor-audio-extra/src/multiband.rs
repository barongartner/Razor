//! Three-band compressor. Linkwitz-Riley 4th order crossovers split the signal; the low band
//! also runs through the high crossover's allpass so all three bands share the same phase and
//! sum flat. Each band has a stereo-linked soft-knee compressor.

use crate::util::*;
use razor_core::EffectInstance;

const KNEE: f32 = 6.0;

#[derive(Copy, Clone, Default)]
struct ChanState {
    x1: Lr4State,
    x2: Lr4State,
    ap: BiquadState,
}

#[derive(Copy, Clone)]
struct Band {
    thr: f32,
    ratio: f32,
    gain: f32,
    env: Follower,
    /// Gain reduction in dB, smoothed.
    gr: f32,
    makeup: Smooth,
}

pub struct Multiband {
    rate: f64,
    ch: usize,
    x1: Lr4Coefs,
    x2: Lr4Coefs,
    st: Vec<ChanState>,
    bands: [Band; 3],
    att: f32,
    rel: f32,
    out: Smooth,
    mix: Smooth,
}

impl Multiband {
    pub fn new(rate: f64, ch: usize) -> Multiband {
        let band = Band {
            thr: -24.0,
            ratio: 2.0,
            gain: 1.0,
            env: Follower::new(0.5, 40.0, rate),
            gr: 0.0,
            makeup: Smooth::new(rate, 10.0),
        };
        Multiband {
            rate,
            ch,
            x1: Lr4Coefs::new(200.0, rate),
            x2: Lr4Coefs::new(3000.0, rate),
            st: vec![ChanState::default(); ch],
            bands: [band; 3],
            att: 0.0,
            rel: 0.0,
            out: Smooth::new(rate, 10.0),
            mix: Smooth::new(rate, 10.0),
        }
    }

    fn read(&mut self, e: &EffectInstance, ctx: &Ctx) -> (f32, f32) {
        let t = ctx.t;
        let f1 = pf(e, "low_freq", t, 200.0).clamp(20.0, self.rate * 0.2);
        let f2 = pf(e, "high_freq", t, 3000.0).clamp(f1 * 1.5, self.rate * 0.45);
        if f1 != self.x1.freq {
            self.x1 = Lr4Coefs::new(f1, self.rate);
        }
        if f2 != self.x2.freq {
            self.x2 = Lr4Coefs::new(f2, self.rate);
        }
        const NAMES: [[&str; 3]; 3] = [
            ["low_threshold", "low_ratio", "low_gain"],
            ["mid_threshold", "mid_ratio", "mid_gain"],
            ["high_threshold", "high_ratio", "high_gain"],
        ];
        for (b, n) in self.bands.iter_mut().zip(NAMES) {
            b.thr = pf(e, n[0], t, -24.0) as f32;
            b.ratio = pf(e, n[1], t, 2.0).max(1.0) as f32;
            b.gain = db_to_gain(pf(e, n[2], t, 0.0)) as f32;
        }
        self.att = time_coef(pf(e, "attack", t, 15.0), self.rate) as f32;
        self.rel = time_coef(pf(e, "release", t, 150.0), self.rate) as f32;
        let out = db_to_gain(pf(e, "output", t, 0.0)) as f32;
        let mix = (pf(e, "mix", t, 100.0) / 100.0).clamp(0.0, 1.0) as f32;
        (out, mix)
    }
}

impl Processor for Multiband {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let (out, mix) = self.read(e, ctx);
        let ch = chans(buf, self.ch);
        let mut parts = [[0.0f64; 3]; MAX_CHANNELS];
        for i in 0..buf.frames {
            // Split every channel, track the linked peak per band.
            let mut peak = [0.0f32; 3];
            for c in 0..ch {
                let x = buf.ch(c)[i] as f64;
                let s = &mut self.st[c];
                let (lo, rest) = s.x1.split(&self.x1, x);
                let (mid, hi) = s.x2.split(&self.x2, rest);
                let lo = s.ap.tick(&self.x2.ap, lo);
                parts[c] = [lo, mid, hi];
                for b in 0..3 {
                    peak[b] = peak[b].max(parts[c][b].abs() as f32);
                }
            }
            let mut g = [1.0f32; 3];
            for (b, band) in self.bands.iter_mut().enumerate() {
                let lvl = lin_to_db(band.env.tick(peak[b]));
                let target = comp_gain_db(lvl, band.thr, band.ratio, KNEE);
                let coef = if target < band.gr { self.att } else { self.rel };
                band.gr = target + (band.gr - target) * coef;
                g[b] = db_to_lin(band.gr) * band.makeup.next(band.gain);
            }
            let o = self.out.next(out);
            let m = self.mix.next(mix);
            for c in 0..ch {
                let p = parts[c];
                let wet = (p[0] * g[0] as f64 + p[1] * g[1] as f64 + p[2] * g[2] as f64) as f32;
                // The dry path for parallel mixing is the band sum (allpass phase) so the
                // blend never combs.
                let dry = (p[0] + p[1] + p[2]) as f32;
                buf.ch_mut(c)[i] = (dry + (wet - dry) * m) * o;
            }
        }
    }
    fn reset(&mut self) {
        for s in self.st.iter_mut() {
            *s = ChanState::default();
        }
        for b in self.bands.iter_mut() {
            b.gr = 0.0;
            b.env.env = 0.0;
            b.makeup.reset();
        }
        self.out.reset();
        self.mix.reset();
    }
}

#[cfg(test)]
mod tests {
    use crate::util::testing::*;
    use razor_core::EffectInstance;

    fn transparent() -> EffectInstance {
        let mut e = inst("razor.audio.multiband");
        for b in ["low", "mid", "high"] {
            setf(&mut e, &format!("{b}_ratio"), 1.0);
        }
        e
    }

    #[test]
    fn crossovers_sum_flat_within_a_tenth_of_a_db() {
        for (f1, f2) in [(200.0, 3000.0), (80.0, 1000.0), (500.0, 12000.0)] {
            let mut e = transparent();
            setf(&mut e, "low_freq", f1);
            setf(&mut e, "high_freq", f2);
            let n = 16384;
            let mut x = vec![0.0f32; n];
            x[0] = 1.0;
            let y = run_id(&e, &[x]);
            // Unwindowed FFT of the impulse response: the magnitude response.
            use rustfft::{FftPlanner, num_complex::Complex};
            let mut b: Vec<Complex<f64>> =
                y[0].iter().map(|v| Complex::new(*v as f64, 0.0)).collect();
            FftPlanner::new().plan_fft_forward(n).process(&mut b);
            let bw = RATE / n as f64;
            let mut worst = 0.0f64;
            for (k, c) in b.iter().enumerate().take(n / 2) {
                let f = k as f64 * bw;
                if (20.0..=20000.0).contains(&f) {
                    worst = worst.max((20.0 * c.norm().log10()).abs());
                }
            }
            assert!(worst < 0.1, "{f1}/{f2}: sum deviates {worst} dB");
        }
    }

    #[test]
    fn loud_low_band_compresses_alone() {
        let mut e = inst("razor.audio.multiband");
        setf(&mut e, "low_threshold", -30.0);
        setf(&mut e, "low_ratio", 8.0);
        setf(&mut e, "mid_ratio", 1.0);
        setf(&mut e, "high_ratio", 1.0);
        let n = 48000;
        let x: Vec<f32> = sine(60.0, 0.5, n)
            .iter()
            .zip(sine(1000.0, 0.1, n))
            .map(|(a, b)| a + b)
            .collect();
        let y = run_id(&e, &[x.clone(), x]);
        let low = tone_db(&y[0][24000..], 60.0);
        let mid = tone_db(&y[0][24000..], 1000.0);
        // 60 Hz at -6 dB peak, 24 dB over the threshold, 8:1 -> about 21 dB down.
        assert!(low < -6.0 - 15.0, "low band {low}");
        assert!((mid + 20.0).abs() < 0.5, "mid band {mid}");
    }
}
