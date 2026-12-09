//! Bitcrusher: sample-and-hold down to a lower rate, then quantize to fewer bits.

use crate::util::*;
use razor_core::EffectInstance;

pub struct Bitcrusher {
    rate: f64,
    ch: usize,
    phase: f64,
    held: [f32; MAX_CHANNELS],
    mix: Smooth,
}

impl Bitcrusher {
    pub fn new(rate: f64, ch: usize) -> Bitcrusher {
        Bitcrusher {
            rate,
            ch,
            phase: 1.0,
            held: [0.0; MAX_CHANNELS],
            mix: Smooth::new(rate, 10.0),
        }
    }
}

impl Processor for Bitcrusher {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let bits = pf(e, "bits", ctx.t, 8.0).clamp(1.0, 24.0);
        let step_hz = pf(e, "sample_rate", ctx.t, 11025.0).clamp(1.0, self.rate);
        let mix = (pf(e, "mix", ctx.t, 100.0) / 100.0).clamp(0.0, 1.0) as f32;
        // Levels per unit: 2^(bits - 1), fractional bits blend smoothly.
        let q = 2f64.powf(bits - 1.0) as f32;
        let inv_q = 1.0 / q;
        let inc = step_hz / self.rate;
        let ch = chans(buf, self.ch);
        for i in 0..buf.frames {
            self.phase += inc;
            let take = self.phase >= 1.0;
            if take {
                self.phase -= self.phase.floor();
            }
            let m = self.mix.next(mix);
            for c in 0..ch {
                let x = buf.ch(c)[i];
                if take {
                    self.held[c] = ((x * q).round() * inv_q).clamp(-1.0, 1.0);
                }
                let y = self.held[c];
                buf.ch_mut(c)[i] = x + (y - x) * m;
            }
        }
    }
    fn reset(&mut self) {
        self.phase = 1.0;
        self.held = [0.0; MAX_CHANNELS];
        self.mix.reset();
    }
}

#[cfg(test)]
mod tests {
    use crate::util::testing::*;

    #[test]
    fn fewer_bits_fewer_levels_and_held_samples() {
        let x = sine(97.0, 0.9, 4800);
        let mut e = inst("razor.audio.bitcrusher");
        setf(&mut e, "bits", 4.0);
        setf(&mut e, "sample_rate", 12000.0);
        let y = run_id(&e, &[x]);
        let mut levels: Vec<i32> = y[0].iter().map(|v| (v * 8.0).round() as i32).collect();
        for v in &y[0] {
            assert!(
                ((v * 8.0) - (v * 8.0).round()).abs() < 1e-5,
                "{v} not on a 4-bit level"
            );
        }
        // Held for exactly 4 samples (48000 / 12000); the first new value lands on sample 3.
        for k in (3..4000).step_by(4) {
            assert_eq!(y[0][k], y[0][k + 1]);
            assert_eq!(y[0][k], y[0][k + 3]);
        }
        levels.sort();
        levels.dedup();
        assert!(levels.len() <= 17, "{} levels", levels.len());
    }

    #[test]
    fn mix_zero_is_dry() {
        let x = noise(2000, 0.5, 3);
        let mut e = inst("razor.audio.bitcrusher");
        setf(&mut e, "mix", 0.0);
        let y = run_id(&e, &[x.clone()]);
        assert_eq!(y[0], x);
    }
}
