//! Telephone / Radio: band-limit the voice, add the honk of a small speaker, and a little
//! grit (soft clipping). Styles set the band and color.

use crate::saturate::fast_tanh;
use crate::util::*;
use razor_core::EffectInstance;

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Style {
    pub low: f64,
    pub high: f64,
    /// 2 or 4 sections per side (24 or 48 dB per octave).
    pub sections: usize,
    pub bell_freq: f64,
    pub bell_db: f64,
    /// Drive added on top of the Grit knob, in dB at 100%.
    pub drive_db: f64,
    /// Extra bit crunch (0 none), in bits.
    pub bits: f64,
}

pub fn style(name: &str) -> Style {
    match name {
        "cellphone" => Style {
            low: 400.0,
            high: 3000.0,
            sections: 4,
            bell_freq: 1800.0,
            bell_db: 4.0,
            drive_db: 18.0,
            bits: 9.0,
        },
        "am_radio" => Style {
            low: 200.0,
            high: 4500.0,
            sections: 2,
            bell_freq: 1000.0,
            bell_db: 2.0,
            drive_db: 12.0,
            bits: 0.0,
        },
        "walkie_talkie" => Style {
            low: 500.0,
            high: 2500.0,
            sections: 4,
            bell_freq: 1200.0,
            bell_db: 6.0,
            drive_db: 26.0,
            bits: 0.0,
        },
        "megaphone" => Style {
            low: 600.0,
            high: 4000.0,
            sections: 2,
            bell_freq: 1600.0,
            bell_db: 9.0,
            drive_db: 22.0,
            bits: 0.0,
        },
        _ => Style {
            low: 300.0,
            high: 3400.0,
            sections: 4,
            bell_freq: 1500.0,
            bell_db: 3.0,
            drive_db: 14.0,
            bits: 0.0,
        },
    }
}

#[derive(Copy, Clone, Default)]
struct Chan {
    hp: [BiquadState; 2],
    lp: [BiquadState; 2],
    bell: BiquadState,
    post: [BiquadState; 2],
}

pub struct Telephone {
    rate: f64,
    ch: usize,
    st: Vec<Chan>,
    cur: Option<Style>,
    hp: [Coefs; 2],
    lp: [Coefs; 2],
    bell: Coefs,
    drive: Smooth,
    out: Smooth,
    mix: Smooth,
}

impl Telephone {
    pub fn new(rate: f64, ch: usize) -> Telephone {
        Telephone {
            rate,
            ch,
            st: vec![Chan::default(); ch],
            cur: None,
            hp: [Coefs::IDENTITY; 2],
            lp: [Coefs::IDENTITY; 2],
            bell: Coefs::IDENTITY,
            drive: Smooth::new(rate, 10.0),
            out: Smooth::new(rate, 10.0),
            mix: Smooth::new(rate, 10.0),
        }
    }
    fn design(&mut self, s: Style) {
        let qs: &[f64] = if s.sections == 4 {
            razor_audio::dsp::butterworth_qs(4)
        } else {
            razor_audio::dsp::butterworth_qs(2)
        };
        for k in 0..2 {
            if k < qs.len() {
                self.hp[k] = Coefs::new(FilterKind::HighPass, s.low, qs[k], 0.0, self.rate);
                self.lp[k] = Coefs::new(FilterKind::LowPass, s.high, qs[k], 0.0, self.rate);
            } else {
                self.hp[k] = Coefs::IDENTITY;
                self.lp[k] = Coefs::IDENTITY;
            }
        }
        self.bell = Coefs::new(FilterKind::Bell, s.bell_freq, 1.2, s.bell_db, self.rate);
        self.cur = Some(s);
    }
}

impl Processor for Telephone {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let s = style(ps(e, "style", "telephone"));
        if self.cur != Some(s) {
            self.design(s);
        }
        let grit = (pf(e, "drive", ctx.t, 30.0) / 100.0).clamp(0.0, 1.0);
        let g = db_to_gain(s.drive_db * grit) as f32;
        let out = db_to_gain(pf(e, "output", ctx.t, 0.0)) as f32;
        let mix = (pf(e, "mix", ctx.t, 100.0) / 100.0).clamp(0.0, 1.0) as f32;
        let q = if s.bits > 0.0 && grit > 0.0 {
            2f32.powf((s.bits + (1.0 - grit) * 8.0) as f32)
        } else {
            0.0
        };
        let ch = chans(buf, self.ch);
        for i in 0..buf.frames {
            let gd = self.drive.next(g);
            let o = self.out.next(out);
            let m = self.mix.next(mix);
            // Soft clip with level compensation so Grit changes tone more than loudness.
            let comp = if gd > 1.001 {
                0.25 / fast_tanh(0.25 * gd)
            } else {
                1.0
            };
            for c in 0..ch {
                let st = &mut self.st[c];
                let x = buf.ch(c)[i];
                let mut v = x as f64;
                for k in 0..2 {
                    v = st.hp[k].tick(&self.hp[k], v);
                    v = st.lp[k].tick(&self.lp[k], v);
                }
                v = st.bell.tick(&self.bell, v);
                let mut y = v as f32;
                if gd > 1.001 {
                    y = fast_tanh(gd * y) * comp;
                }
                if q > 0.0 {
                    y = (y * q).round() / q;
                }
                // Band-limit again after the clipper so its harmonics stay inside the band.
                let mut w = y as f64;
                w = st.post[0].tick(&self.lp[0], w);
                w = st.post[1].tick(&self.hp[0], w);
                let y = w as f32 * o;
                buf.ch_mut(c)[i] = x + (y - x) * m;
            }
        }
    }
    fn reset(&mut self) {
        for s in self.st.iter_mut() {
            *s = Chan::default();
        }
        self.drive.reset();
        self.out.reset();
        self.mix.reset();
    }
}

#[cfg(test)]
mod tests {
    use crate::util::testing::*;
    use razor_core::Value;

    fn gain(style: &str, freq: f64) -> f64 {
        let mut e = inst("razor.audio.telephone");
        set(&mut e, "style", Value::Choice(style.into()));
        setf(&mut e, "drive", 0.0);
        let x = sine(freq, 0.25, 48000);
        let y = run_id(&e, &[x.clone()]);
        tone_db(&y[0][24000..], freq) - tone_db(&x[24000..], freq)
    }

    #[test]
    fn telephone_band_limits() {
        let mid = gain("telephone", 1000.0);
        assert!(mid.abs() < 3.0, "1 kHz {mid}");
        assert!(gain("telephone", 100.0) < mid - 30.0);
        assert!(gain("telephone", 8000.0) < mid - 30.0);
        for s in ["cellphone", "am_radio", "walkie_talkie", "megaphone"] {
            let m = gain(s, 1200.0);
            assert!(gain(s, 60.0) < m - 20.0, "{s} lows");
            assert!(gain(s, 12000.0) < m - 20.0, "{s} highs");
        }
    }

    #[test]
    fn grit_keeps_level_in_check() {
        let mut e = inst("razor.audio.telephone");
        setf(&mut e, "drive", 100.0);
        set(&mut e, "style", Value::Choice("walkie_talkie".into()));
        let x = sine(1000.0, 0.9, 48000);
        let y = run_id(&e, &[x]);
        let p = y[0].iter().fold(0.0f32, |a, v| a.max(v.abs()));
        assert!(p < 2.0 && y[0].iter().all(|v| v.is_finite()), "peak {p}");
    }
}
