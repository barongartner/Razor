//! Vocal Enhancer: one knob for voiceover. In order: rumble high-pass, mud cut, presence and air
//! boosts, a gentle compressor with makeup gain, then a de-esser keyed on the sibilant band. Every stage scales
//! with `amount`, and 0% is an exact bypass.

use crate::util::*;
use razor_core::EffectInstance;

#[derive(Copy, Clone, Default)]
struct Chan {
    hpf: BiquadState,
    mud: BiquadState,
    presence: BiquadState,
    air: BiquadState,
    sib: [BiquadState; 2],
}

struct Settings {
    amount: f64,
    high: bool,
}

pub struct VocalEnhancer {
    rate: f64,
    ch: usize,
    st: Vec<Chan>,
    key: (f64, bool),
    hpf: Coefs,
    mud: Coefs,
    presence: Coefs,
    air: Coefs,
    sib: Coefs,
    // De-esser and compressor (stereo linked).
    sib_env: Follower,
    full_env: Follower,
    ds_gain: Smooth,
    comp_env: Follower,
    comp_gr: f32,
    comp_att: f32,
    comp_rel: f32,
    thr: f32,
    ratio: f32,
    ds_max: f32,
    makeup: f32,
    out: Smooth,
    wet: Smooth,
}

impl VocalEnhancer {
    pub fn new(rate: f64, ch: usize) -> VocalEnhancer {
        let mut v = VocalEnhancer {
            rate,
            ch,
            st: vec![Chan::default(); ch],
            key: (f64::NAN, false),
            hpf: Coefs::IDENTITY,
            mud: Coefs::IDENTITY,
            presence: Coefs::IDENTITY,
            air: Coefs::IDENTITY,
            sib: Coefs::IDENTITY,
            sib_env: Follower::new(0.5, 60.0, rate),
            full_env: Follower::new(0.5, 60.0, rate),
            ds_gain: Smooth::new(rate, 2.0),
            comp_env: Follower::new(1.0, 80.0, rate),
            comp_gr: 0.0,
            comp_att: time_coef(8.0, rate) as f32,
            comp_rel: time_coef(140.0, rate) as f32,
            thr: -20.0,
            ratio: 1.0,
            ds_max: 0.0,
            makeup: 1.0,
            out: Smooth::new(rate, 10.0),
            wet: Smooth::new(rate, 30.0),
        };
        v.design(&Settings {
            amount: 0.5,
            high: false,
        });
        v
    }

    fn design(&mut self, s: &Settings) {
        let a = s.amount;
        let r = self.rate;
        let (mud_f, pres_f, sib_f) = if s.high {
            (350.0, 4500.0, 7500.0)
        } else {
            (250.0, 3000.0, 6000.0)
        };
        self.hpf = Coefs::new(
            FilterKind::HighPass,
            60.0 + 40.0 * a,
            std::f64::consts::FRAC_1_SQRT_2,
            0.0,
            r,
        );
        self.mud = Coefs::new(FilterKind::Bell, mud_f, 1.0, -3.0 * a, r);
        self.presence = Coefs::new(FilterKind::Bell, pres_f, 0.8, 5.0 * a, r);
        self.air = Coefs::new(FilterKind::HighShelf, 10000.0, 0.707, 2.5 * a, r);
        self.sib = Coefs::new(
            FilterKind::HighPass,
            sib_f,
            std::f64::consts::FRAC_1_SQRT_2,
            0.0,
            r,
        );
        self.thr = (-16.0 - 6.0 * a) as f32;
        self.ratio = (1.0 + 2.5 * a) as f32;
        self.ds_max = (10.0 * a) as f32;
        self.makeup = db_to_gain(3.0 * a) as f32;
    }
}

impl Processor for VocalEnhancer {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let amount = (pf(e, "amount", ctx.t, 50.0) / 100.0).clamp(0.0, 1.0);
        let high = ps(e, "voice", "low") == "high";
        // Quantize the knob a little so a keyframed sweep doesn't redesign every block.
        let qa = (amount * 200.0).round() / 200.0;
        if (qa, high) != self.key {
            self.key = (qa, high);
            self.design(&Settings {
                amount: qa.max(0.005),
                high,
            });
        }
        let out = db_to_gain(pf(e, "output", ctx.t, 0.0)) as f32;
        // Bypass blend: at 0% the dry signal passes exactly.
        let wet_target = (amount * 20.0).min(1.0) as f32;
        if wet_target == 0.0 && self.wet.settled(0.0) && out == 1.0 && self.out.settled(1.0) {
            return;
        }
        let ch = chans(buf, self.ch);
        let mut tmp = [0.0f32; MAX_CHANNELS];
        for i in 0..buf.frames {
            let mut pk_sib = 0.0f32;
            let mut pk_full = 0.0f32;
            for c in 0..ch {
                let s = &mut self.st[c];
                let mut x = buf.ch(c)[i] as f64;
                x = s.hpf.tick(&self.hpf, x);
                x = s.mud.tick(&self.mud, x);
                x = s.presence.tick(&self.presence, x);
                x = s.air.tick(&self.air, x);
                let h = s.sib[0].tick(&self.sib, x);
                let h = s.sib[1].tick(&self.sib, h);
                tmp[c] = x as f32;
                pk_sib = pk_sib.max(h.abs() as f32);
                pk_full = pk_full.max(x.abs() as f32);
            }
            // De-ess: when the sibilant band comes within 10 dB of the whole signal (an s
            // sound, where it dominates) and is louder than -40 dBFS, turn the voice down for
            // its duration. Words without sibilance never trigger it.
            let se = lin_to_db(self.sib_env.tick(pk_sib));
            let fe = lin_to_db(self.full_env.tick(pk_full));
            let over = (se - (fe - 10.0)).min(se + 40.0).max(0.0);
            let ds_db = -(over * 2.0).min(self.ds_max);
            let ds = db_to_lin(self.ds_gain.next(ds_db));
            // Compressor first (on the EQ'd voice), de-esser after it so the compressor can't
            // undo the de-essing by easing off during the s.
            let lvl = lin_to_db(self.comp_env.tick(pk_full));
            let target = comp_gain_db(lvl, self.thr, self.ratio, 8.0);
            let coef = if target < self.comp_gr {
                self.comp_att
            } else {
                self.comp_rel
            };
            self.comp_gr = target + (self.comp_gr - target) * coef;
            let g = db_to_lin(self.comp_gr) * ds * self.makeup * self.out.next(out);
            let w = self.wet.next(wet_target);
            for c in 0..ch {
                let x = buf.ch(c)[i];
                buf.ch_mut(c)[i] = x + (tmp[c] * g - x) * w;
            }
        }
    }
    fn reset(&mut self) {
        for s in self.st.iter_mut() {
            *s = Chan::default();
        }
        self.sib_env.env = 0.0;
        self.full_env.env = 0.0;
        self.comp_env.env = 0.0;
        self.comp_gr = 0.0;
        self.ds_gain.reset();
        self.out.reset();
        self.wet.reset();
    }
}

#[cfg(test)]
mod tests {
    use crate::util::testing::*;

    fn gain(amount: f64, freq: f64, amp: f64) -> f64 {
        let mut e = inst("razor.audio.vocal_enhancer");
        setf(&mut e, "amount", amount);
        let x = sine(freq, amp, 48000);
        let y = run_id(&e, &[x.clone()]);
        tone_db(&y[0][24000..], freq) - tone_db(&x[24000..], freq)
    }

    #[test]
    fn zero_amount_is_exact_bypass() {
        let x = noise(20000, 0.5, 5);
        let mut e = inst("razor.audio.vocal_enhancer");
        setf(&mut e, "amount", 0.0);
        let y = run_id(&e, &[x.clone(), x.clone()]);
        assert_eq!(y[0], x);
    }

    #[test]
    fn adds_presence_and_cuts_rumble() {
        // Quiet tones so the compressor stays out of it.
        let pres = gain(100.0, 3000.0, 0.01) - gain(100.0, 1000.0, 0.01);
        assert!(pres > 3.0, "presence lift {pres}");
        let rumble = gain(100.0, 30.0, 0.01) - gain(100.0, 1000.0, 0.01);
        assert!(rumble < -12.0, "rumble {rumble}");
    }

    #[test]
    fn de_esser_tames_loud_sibilance() {
        // 7 kHz relative to 1 kHz: loud (de-esser and compressor act) vs quiet (static EQ only).
        let quiet = gain(100.0, 7000.0, 0.005) - gain(100.0, 1000.0, 0.005);
        let loud = gain(100.0, 7000.0, 0.3) - gain(100.0, 1000.0, 0.3);
        assert!(
            loud < quiet - 6.0,
            "sibilance not reduced: quiet {quiet} loud {loud}"
        );
    }

    #[test]
    fn compressor_evens_level() {
        let soft = gain(100.0, 1000.0, 0.02);
        let hot = gain(100.0, 1000.0, 0.7);
        assert!(hot < soft - 6.0, "soft {soft} hot {hot}");
    }
}
