//! Saturation / distortion: tape, tube and hard clip, run at 2x the sample rate through a
//! polyphase 63-tap Kaiser halfband filter pair (about 80 dB stopband, flat to 20 kHz at
//! 48 kHz) so the harmonics don't alias back down. Latency is a fixed 31 samples (reported,
//! so the mixer compensates it).

use crate::util::*;
use razor_core::EffectInstance;

/// Number of even taps (the polyphase branch that carries all the work).
const HALF: usize = 32;
const TAPS: usize = 2 * HALF - 1;
const CENTER: usize = HALF - 1;
const MASK: usize = HALF - 1;
/// Delays of the center-tap branch, in base-rate samples, for the up and down filters.
const UP_ODD: usize = (CENTER - 1) / 2;
const DOWN_ODD: usize = (CENTER + 1) / 2;
pub const LATENCY: usize = CENTER;

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    for k in 1..50 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
        if term < 1e-12 * sum {
            break;
        }
    }
    sum
}

/// Even-indexed taps of the halfband (the odd ones are zero apart from the center, 0.5).
fn halfband_even() -> [f32; HALF] {
    let beta = 7.86; // Kaiser for about 80 dB
    let mut h = [0.0f64; TAPS];
    for (j, v) in h.iter_mut().enumerate() {
        let n = j as f64 - CENTER as f64;
        let sinc = if n == 0.0 {
            1.0
        } else {
            (std::f64::consts::PI * n / 2.0).sin() / (std::f64::consts::PI * n / 2.0)
        };
        let r = n / CENTER as f64;
        let w = bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / bessel_i0(beta);
        *v = 0.5 * sinc * w;
    }
    let sum: f64 = h.iter().sum();
    let mut even = [0.0f32; HALF];
    for i in 0..HALF {
        even[i] = (h[2 * i] / sum) as f32;
    }
    even
}

#[derive(Copy, Clone)]
struct Chan {
    xh: [f32; HALF],
    we: [f32; HALF],
    wo: [f32; HALF],
    p: usize,
    dc: DcBlock,
    lp: OnePole,
    tilt: OnePole,
}

#[derive(Copy, Clone, PartialEq)]
enum Mode {
    Tape,
    Tube,
    Hard,
}

const TUBE_BIAS: f32 = 0.25;

#[inline]
fn shape(mode: Mode, g: f32, x: f32) -> f32 {
    match mode {
        Mode::Tape => fast_tanh(g * x),
        Mode::Tube => fast_tanh(g * x + TUBE_BIAS) - fast_tanh(TUBE_BIAS),
        Mode::Hard => (g * x).clamp(-1.0, 1.0),
    }
}

/// tanh to about 1e-4, cheap enough to run twice per sample at 2x.
#[inline]
pub fn fast_tanh(x: f32) -> f32 {
    let x = x.clamp(-9.0, 9.0);
    let x2 = x * x;
    // Pade 7/6.
    let n = x * (135135.0 + x2 * (17325.0 + x2 * (378.0 + x2)));
    let d = 135135.0 + x2 * (62370.0 + x2 * (3150.0 + x2 * 28.0));
    (n / d).clamp(-1.0, 1.0)
}

pub struct Saturation {
    ch: usize,
    h: [f32; HALF],
    st: Vec<Chan>,
    dry: Vec<DelayLine>,
    drive: Smooth,
    comp: Smooth,
    tone: Smooth,
    mix: Smooth,
}

impl Saturation {
    pub fn new(rate: f64, ch: usize) -> Saturation {
        let c = Chan {
            xh: [0.0; HALF],
            we: [0.0; HALF],
            wo: [0.0; HALF],
            p: 0,
            dc: DcBlock::new(rate * 2.0),
            lp: OnePole::lowpass(16000.0, rate * 2.0),
            tilt: OnePole::lowpass(700.0, rate),
        };
        Saturation {
            ch,
            h: halfband_even(),
            st: vec![c; ch],
            dry: (0..ch).map(|_| DelayLine::new(LATENCY + 1)).collect(),
            drive: Smooth::new(rate, 10.0),
            comp: Smooth::new(rate, 10.0),
            tone: Smooth::new(rate, 10.0),
            mix: Smooth::new(rate, 10.0),
        }
    }
}

impl Processor for Saturation {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let t = ctx.t;
        let mode = match ps(e, "mode", "tape") {
            "tube" => Mode::Tube,
            "hard" => Mode::Hard,
            _ => Mode::Tape,
        };
        let g = db_to_gain(pf(e, "drive", t, 6.0).clamp(0.0, 48.0)) as f32;
        // Level compensation: a -12 dBFS signal comes out at about the level it went in.
        let comp = 0.25 / shape(mode, g, 0.25).abs().max(1e-6)
            * db_to_gain(pf(e, "output", t, 0.0)) as f32;
        let tone = (pf(e, "tone", t, 0.0) / 100.0).clamp(-1.0, 1.0) as f32;
        let mix = (pf(e, "mix", t, 100.0) / 100.0).clamp(0.0, 1.0) as f32;
        let h = self.h;
        let ch = chans(buf, self.ch);
        for i in 0..buf.frames {
            let gd = self.drive.next(g);
            let cp = self.comp.next(comp);
            let tn = self.tone.next(tone);
            let m = self.mix.next(mix);
            for c in 0..ch {
                let x = buf.ch(c)[i];
                let s = &mut self.st[c];
                s.p = (s.p + 1) & MASK;
                s.xh[s.p] = x;
                // Upsample: even phase through the even taps, odd phase is the center tap.
                let mut ve = 0.0;
                for (k, hk) in h.iter().enumerate() {
                    ve += hk * s.xh[(s.p.wrapping_sub(k)) & MASK];
                }
                let vo = 0.5 * s.xh[(s.p.wrapping_sub(UP_ODD)) & MASK];
                let (ve, vo) = (2.0 * ve, 2.0 * vo);
                let mut we = shape(mode, gd, ve);
                let mut wo = shape(mode, gd, vo);
                if mode == Mode::Tube {
                    we = s.dc.tick(we);
                    wo = s.dc.tick(wo);
                }
                if mode == Mode::Tape {
                    we = s.lp.tick(we);
                    wo = s.lp.tick(wo);
                }
                s.we[s.p] = we;
                s.wo[s.p] = wo;
                // Downsample: even taps on the even samples, center tap on an odd one.
                let mut y = 0.0;
                for (k, hk) in h.iter().enumerate() {
                    y += hk * s.we[(s.p.wrapping_sub(k)) & MASK];
                }
                y += 0.5 * s.wo[(s.p.wrapping_sub(DOWN_ODD)) & MASK];
                y *= cp;
                if tn != 0.0 {
                    let lo = s.tilt.tick(y);
                    let hi = y - lo;
                    y = lo * (1.0 - 0.5 * tn) + hi * (1.0 + 0.5 * tn);
                } else {
                    s.tilt.tick(y);
                }
                let line = &mut self.dry[c];
                line.push(x);
                let d = line.tap(LATENCY);
                buf.ch_mut(c)[i] = d + (y - d) * m;
            }
        }
    }
    fn reset(&mut self) {
        for s in self.st.iter_mut() {
            s.xh = [0.0; HALF];
            s.we = [0.0; HALF];
            s.wo = [0.0; HALF];
            s.dc.reset();
            s.lp.reset();
            s.tilt.reset();
        }
        for l in self.dry.iter_mut() {
            l.clear();
        }
        self.drive.reset();
        self.comp.reset();
        self.tone.reset();
        self.mix.reset();
    }
    fn latency(&self) -> usize {
        LATENCY
    }
}

#[cfg(test)]
mod tests {
    use crate::util::testing::*;
    use razor_core::Value;

    fn harmonics(mode: &str, drive: f64) -> (f64, f64, f64) {
        let mut e = inst("razor.audio.saturation");
        set(&mut e, "mode", Value::Choice(mode.into()));
        setf(&mut e, "drive", drive);
        let y = run_id(&e, &[sine(1000.0, 0.5, 48000)]);
        let t = &y[0][24000..];
        (tone_db(t, 1000.0), tone_db(t, 2000.0), tone_db(t, 3000.0))
    }

    #[test]
    fn tape_adds_odd_harmonics_tube_adds_even() {
        let (f, h2, h3) = harmonics("tape", 12.0);
        assert!(h3 - f > -30.0, "tape 3rd {}", h3 - f);
        assert!(h2 - f < -50.0, "tape 2nd {}", h2 - f);
        let (f, h2, _) = harmonics("tube", 12.0);
        assert!(h2 - f > -40.0, "tube 2nd {}", h2 - f);
    }

    #[test]
    fn little_drive_is_nearly_clean_and_aligned() {
        // Quiet signal, no drive: identity delayed by the reported latency.
        let mut e = inst("razor.audio.saturation");
        setf(&mut e, "drive", 0.0);
        set(&mut e, "mode", Value::Choice("hard".into()));
        let x = sine(1000.0, 0.1, 9600);
        let y = run_id(&e, &[x.clone()]);
        let mut err = 0.0f32;
        for i in 2000..9600 {
            err = err.max((y[0][i] - x[i - super::LATENCY]).abs());
        }
        assert!(err < 2e-3, "error {err}");
    }

    #[test]
    fn oversampling_cuts_aliasing() {
        // 9 kHz driven hard: without oversampling the 5th harmonic (45 kHz) folds to 3 kHz. At 2x
        // it sits below the 48 kHz inner Nyquist and the halfband removes it. (The 9th, 81 kHz,
        // still folds to 15 kHz at 2x; that needs 4x and is far quieter on real material.)
        let drive = 18.0;
        let mut e = inst("razor.audio.saturation");
        set(&mut e, "mode", Value::Choice("tape".into()));
        setf(&mut e, "drive", drive);
        let x = sine(9000.0, 0.5, 48000);
        let y = run_id(&e, &[x.clone()]);
        let g = 10f32.powf(drive as f32 / 20.0);
        let naive: Vec<f32> = x.iter().map(|v| super::fast_tanh(g * v)).collect();
        for f in [3000.0] {
            let ours = tone_db(&y[0][24000..], f) - tone_db(&y[0][24000..], 9000.0);
            let theirs = tone_db(&naive[24000..], f) - tone_db(&naive[24000..], 9000.0);
            assert!(
                ours < -35.0 && ours < theirs - 15.0,
                "alias at {f}: {ours} dB (no oversampling {theirs} dB)"
            );
        }
    }
}
