//! Transient shaper: level-independent attack and sustain control. Two envelope pairs on the
//! stereo-linked level: a fast-attack vs slow-attack pair rises only at the start of a sound
//! (attack), a slow-release vs fast-release pair rises only in its tail (sustain). Their
//! difference in dB, scaled by the knobs, is the gain.

use crate::util::*;
use razor_core::EffectInstance;

pub struct TransientShaper {
    ch: usize,
    /// Mean-square smoothing (3 ms) ahead of the followers, so noise and the waveform itself
    /// don't read as transients.
    ms: f32,
    ms_coef: f32,
    fast_att: Follower,
    slow_att: Follower,
    fast_rel: Follower,
    slow_rel: Follower,
    /// Gain in dB: rises fast (0.1 ms) so an onset is never dulled, falls over 5 ms.
    gain_db: f32,
    up: f32,
    down: f32,
    out: Smooth,
}

impl TransientShaper {
    pub fn new(rate: f64, ch: usize) -> TransientShaper {
        TransientShaper {
            ch,
            ms: 0.0,
            ms_coef: time_coef(3.0, rate) as f32,
            fast_att: Follower::new(0.5, 80.0, rate),
            slow_att: Follower::new(25.0, 80.0, rate),
            fast_rel: Follower::new(0.02, 25.0, rate),
            slow_rel: Follower::new(0.02, 400.0, rate),
            gain_db: 0.0,
            up: time_coef(0.1, rate) as f32,
            down: time_coef(5.0, rate) as f32,
            out: Smooth::new(rate, 10.0),
        }
    }
}

impl Processor for TransientShaper {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let att = (pf(e, "attack", ctx.t, 0.0) / 100.0).clamp(-1.0, 1.0) as f32;
        let sus = (pf(e, "sustain", ctx.t, 0.0) / 100.0).clamp(-1.0, 1.0) as f32;
        let out = db_to_gain(pf(e, "output", ctx.t, 0.0)) as f32;
        let ch = chans(buf, self.ch);
        for i in 0..buf.frames {
            let mut pk = 0.0f32;
            for c in 0..ch {
                pk = pk.max(buf.ch(c)[i].abs());
            }
            self.ms = pk * pk + (self.ms - pk * pk) * self.ms_coef;
            // Attack reads the smoothed level (noise ripple is not an onset); sustain reads the
            // raw peak, so its tail detector lets go the instant a new sound starts. A floor
            // keeps silence from producing big swings.
            let rms = self.ms.sqrt() + 1e-5;
            let pk = pk + 1e-5;
            let a = lin_to_db(self.fast_att.tick(rms)) - lin_to_db(self.slow_att.tick(rms));
            let s = lin_to_db(self.slow_rel.tick(pk)) - lin_to_db(self.fast_rel.tick(pk));
            // A 2 dB dead band: the ripple of steady noise or a held note is not a transient.
            let db = (att * (a - 2.0).max(0.0) * 1.5 + sus * (s - 2.0).max(0.0) * 0.75)
                .clamp(-30.0, 18.0);
            let c = if db > self.gain_db {
                self.up
            } else {
                self.down
            };
            self.gain_db = db + (self.gain_db - db) * c;
            let g = db_to_lin(self.gain_db) * self.out.next(out);
            for c in 0..ch {
                buf.ch_mut(c)[i] *= g;
            }
        }
    }
    fn reset(&mut self) {
        for f in [
            &mut self.fast_att,
            &mut self.slow_att,
            &mut self.fast_rel,
            &mut self.slow_rel,
        ] {
            f.env = 0.0;
        }
        self.ms = 0.0;
        self.gain_db = 0.0;
        self.out.reset();
    }
}

#[cfg(test)]
mod tests {
    use crate::util::testing::*;

    /// Noise bursts that decay (tau 80 ms) every 500 ms, like drum hits in a room.
    fn hits() -> Vec<f32> {
        let mut x = noise(48000 * 2, 0.8, 21);
        for (i, v) in x.iter_mut().enumerate() {
            let t = (i % 24000) as f32 / 48000.0;
            *v *= (-t / 0.08).exp();
        }
        x
    }

    fn energy(x: &[f32], from_ms: usize, to_ms: usize) -> f64 {
        // Summed over all hits after the first (state warmed up).
        let mut s = 0.0;
        for h in 1..4 {
            let a = h * 24000 + from_ms * 48;
            let b = h * 24000 + to_ms * 48;
            s += x[a..b].iter().map(|v| (*v as f64).powi(2)).sum::<f64>();
        }
        10.0 * s.log10()
    }

    #[test]
    fn attack_boosts_the_front_sustain_cuts_the_tail() {
        let x = hits();
        let mut e = inst("razor.audio.transient_shaper");
        setf(&mut e, "attack", 100.0);
        let y = run_id(&e, &[x.clone()]);
        assert!(
            energy(&y[0], 0, 10) - energy(&x, 0, 10) > 3.0,
            "attack front {}",
            energy(&y[0], 0, 10) - energy(&x, 0, 10)
        );
        assert!(
            (energy(&y[0], 150, 400) - energy(&x, 150, 400)).abs() < 1.5,
            "attack tail {}",
            energy(&y[0], 150, 400) - energy(&x, 150, 400)
        );

        let mut e = inst("razor.audio.transient_shaper");
        setf(&mut e, "sustain", -100.0);
        let y = run_id(&e, &[x.clone()]);
        assert!(
            energy(&y[0], 100, 400) - energy(&x, 100, 400) < -4.0,
            "tail {}",
            energy(&y[0], 100, 400) - energy(&x, 100, 400)
        );
        assert!(
            (energy(&y[0], 0, 5) - energy(&x, 0, 5)).abs() < 1.5,
            "front {}",
            energy(&y[0], 0, 5) - energy(&x, 0, 5)
        );
    }

    #[test]
    fn neutral_is_unity() {
        let x = hits();
        let y = run_id(&inst("razor.audio.transient_shaper"), &[x.clone()]);
        assert!(y[0].iter().zip(&x).all(|(a, b)| (a - b).abs() < 1e-6));
    }
}
