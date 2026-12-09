//! Simple tools: low shelf, high shelf, notch. One biquad each, coefficients rebuilt only when
//! a parameter moves.

use crate::util::*;
use razor_core::EffectInstance;

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Shape {
    LowShelf,
    HighShelf,
    Notch,
}

pub struct SimpleFilter {
    shape: Shape,
    rate: f64,
    ch: usize,
    coefs: Coefs,
    key: [f64; 3],
    st: Vec<BiquadState>,
}

impl SimpleFilter {
    pub fn new(shape: Shape, rate: f64, ch: usize) -> SimpleFilter {
        SimpleFilter {
            shape,
            rate,
            ch,
            coefs: Coefs::IDENTITY,
            key: [f64::NAN; 3],
            st: vec![BiquadState::default(); ch],
        }
    }

    pub fn coefs_for(shape: Shape, freq: f64, q: f64, gain: f64, rate: f64) -> Coefs {
        match shape {
            Shape::LowShelf => Coefs::new(FilterKind::LowShelf, freq, q, gain, rate),
            Shape::HighShelf => Coefs::new(FilterKind::HighShelf, freq, q, gain, rate),
            // Full depth is a true cookbook notch; a shallower depth is a narrow bell cut.
            Shape::Notch => {
                if gain <= -59.9 {
                    Coefs::new(FilterKind::Notch, freq, q, 0.0, rate)
                } else {
                    Coefs::new(FilterKind::Bell, freq, q, gain, rate)
                }
            }
        }
    }
}

impl Processor for SimpleFilter {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let t = ctx.t;
        let (freq, q, gain) = match self.shape {
            Shape::LowShelf => (
                pf(e, "frequency", t, 150.0),
                pf(e, "q", t, 0.707),
                pf(e, "gain", t, -3.0),
            ),
            Shape::HighShelf => (
                pf(e, "frequency", t, 8000.0),
                pf(e, "q", t, 0.707),
                pf(e, "gain", t, 3.0),
            ),
            Shape::Notch => (
                pf(e, "frequency", t, 1000.0),
                pf(e, "q", t, 10.0),
                pf(e, "depth", t, -60.0),
            ),
        };
        let key = [freq, q, gain];
        if key != self.key {
            self.key = key;
            self.coefs = Self::coefs_for(self.shape, freq, q, gain, self.rate);
        }
        for c in 0..chans(buf, self.ch) {
            self.st[c].process(&self.coefs, buf.ch_mut(c));
        }
    }
    fn reset(&mut self) {
        for s in self.st.iter_mut() {
            s.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::util::testing::*;

    fn gain_at(id: &str, set: &[(&str, f64)], freq: f64) -> f64 {
        let mut e = inst(id);
        for (k, v) in set {
            setf(&mut e, k, *v);
        }
        let x = sine(freq, 0.25, 48000);
        let y = run_id(&e, &[x.clone()]);
        tone_db(&y[0][24000..], freq) - tone_db(&x[24000..], freq)
    }

    #[test]
    fn low_shelf_moves_lows_only() {
        let p = [("frequency", 200.0), ("gain", -6.0)];
        assert!((gain_at("razor.audio.low_shelf", &p, 40.0) + 6.0).abs() < 0.5);
        assert!(gain_at("razor.audio.low_shelf", &p, 5000.0).abs() < 0.1);
    }

    #[test]
    fn high_shelf_moves_highs_only() {
        let p = [("frequency", 4000.0), ("gain", 6.0)];
        assert!((gain_at("razor.audio.high_shelf", &p, 16000.0) - 6.0).abs() < 0.5);
        assert!(gain_at("razor.audio.high_shelf", &p, 200.0).abs() < 0.1);
    }

    #[test]
    fn notch_removes_one_frequency() {
        let p = [("frequency", 1000.0), ("q", 10.0)];
        assert!(gain_at("razor.audio.notch", &p, 1000.0) < -40.0);
        assert!(gain_at("razor.audio.notch", &p, 2000.0).abs() < 0.3);
        assert!(gain_at("razor.audio.notch", &p, 500.0).abs() < 0.3);
        let p = [("frequency", 1000.0), ("q", 10.0), ("depth", -12.0)];
        assert!((gain_at("razor.audio.notch", &p, 1000.0) + 12.0).abs() < 0.3);
    }
}
