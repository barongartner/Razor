//! Stereo width (mid/side with bass mono) and the mono maker. Both touch only channels 0 and 1;
//! mono buffers pass through.

use crate::util::*;
use razor_core::EffectInstance;

pub struct StereoWidth {
    rate: f64,
    width: Smooth,
    out: Smooth,
    xo: Lr4Coefs,
    side: Lr4State,
}

impl StereoWidth {
    pub fn new(rate: f64) -> StereoWidth {
        StereoWidth {
            rate,
            width: Smooth::new(rate, 20.0),
            out: Smooth::new(rate, 20.0),
            xo: Lr4Coefs::new(120.0, rate),
            side: Lr4State::default(),
        }
    }
}

impl Processor for StereoWidth {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        if buf.channels < 2 {
            return;
        }
        let w = (pf(e, "width", ctx.t, 130.0) / 100.0).clamp(0.0, 2.0) as f32;
        let bass = pf(e, "bass_mono", ctx.t, 120.0);
        let out = db_to_gain(pf(e, "output", ctx.t, 0.0)) as f32;
        let bass_on = bass >= 1.0;
        if bass_on && (bass - self.xo.freq).abs() > 1e-9 {
            self.xo = Lr4Coefs::new(bass, self.rate);
        }
        if !bass_on && self.width.settled(1.0) && w == 1.0 && self.out.settled(1.0) && out == 1.0 {
            return;
        }
        let (l, r) = buf.pair_mut(0, 1);
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            let wg = self.width.next(w);
            let g = self.out.next(out);
            let m = (*a + *b) * 0.5;
            let mut s = (*a - *b) * 0.5;
            if bass_on {
                // Keep only the side signal above the split: bass is centered.
                let (_, hi) = self.side.split(&self.xo, s as f64);
                s = hi as f32;
            }
            s *= wg;
            *a = (m + s) * g;
            *b = (m - s) * g;
        }
    }
    fn reset(&mut self) {
        self.side.reset();
        self.width.reset();
        self.out.reset();
    }
}

/// `razor.audio.mono`: mix, left, right or swap.
pub struct Mono;

impl Processor for Mono {
    fn process(&mut self, e: &EffectInstance, _ctx: &Ctx, buf: &mut Planar) {
        if buf.channels < 2 {
            return;
        }
        let mode = ps(e, "mode", "mix");
        let (l, r) = buf.pair_mut(0, 1);
        match mode {
            "left" => r.copy_from_slice(l),
            "right" => l.copy_from_slice(r),
            "swap" => l.swap_with_slice(r),
            _ => {
                for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                    let m = (*a + *b) * 0.5;
                    *a = m;
                    *b = m;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::util::testing::*;
    use razor_core::Value;

    #[test]
    fn width_zero_is_mono_and_100_is_identity() {
        let l = noise(9600, 0.3, 1);
        let r = noise(9600, 0.3, 2);
        let mut e = inst("razor.audio.stereo_width");
        setf(&mut e, "width", 0.0);
        setf(&mut e, "bass_mono", 0.0);
        let y = run_id(&e, &[l.clone(), r.clone()]);
        for i in 2000..9600 {
            assert!((y[0][i] - y[1][i]).abs() < 1e-6);
        }
        setf(&mut e, "width", 100.0);
        let y = run_id(&e, &[l.clone(), r.clone()]);
        for i in 0..9600 {
            assert!((y[0][i] - l[i]).abs() < 1e-6 && (y[1][i] - r[i]).abs() < 1e-6);
        }
    }

    #[test]
    fn wider_raises_side_and_bass_mono_centers_lows() {
        let n = 48000;
        // Side-only content: 50 Hz and 2 kHz, opposite polarity in L and R.
        let s: Vec<f32> = sine(50.0, 0.2, n)
            .iter()
            .zip(sine(2000.0, 0.2, n))
            .map(|(a, b)| a + b)
            .collect();
        let neg: Vec<f32> = s.iter().map(|v| -v).collect();
        let mut e = inst("razor.audio.stereo_width");
        setf(&mut e, "width", 200.0);
        setf(&mut e, "bass_mono", 150.0);
        let y = run_id(&e, &[s.clone(), neg]);
        let side: Vec<f32> = y[0].iter().zip(&y[1]).map(|(a, b)| (a - b) * 0.5).collect();
        let tail = &side[24000..];
        assert!(
            tone_db(tail, 50.0) < -14.0 - 25.0,
            "bass side left: {}",
            tone_db(tail, 50.0)
        );
        assert!(
            (tone_db(tail, 2000.0) - (-14.0 + 6.02)).abs() < 0.3,
            "2 kHz side {}",
            tone_db(tail, 2000.0)
        );
    }

    #[test]
    fn mono_modes() {
        let l = sine(440.0, 0.5, 1000);
        let r = vec![0.0f32; 1000];
        let mut e = inst("razor.audio.mono");
        set(&mut e, "mode", Value::Choice("left".into()));
        let y = run_id(&e, &[l.clone(), r.clone()]);
        assert_eq!(y[0], l);
        assert_eq!(y[1], l);
        set(&mut e, "mode", Value::Choice("mix".into()));
        let y = run_id(&e, &[l.clone(), r.clone()]);
        assert!(y[0].iter().zip(&l).all(|(a, b)| (a - b * 0.5).abs() < 1e-7) && y[0] == y[1]);
        set(&mut e, "mode", Value::Choice("swap".into()));
        let y = run_id(&e, &[l.clone(), r.clone()]);
        assert_eq!(y[1], l);
        assert_eq!(y[0], r);
    }
}
