//! Modulation effects: chorus, flanger, phaser.

use crate::util::*;
use razor_core::EffectInstance;

const MAX_VOICES: usize = 4;

pub struct Chorus {
    rate: f64,
    ch: usize,
    lines: Vec<DelayLine>,
    lfo: Lfo,
    mix: Smooth,
    delay: Smooth,
    depth: Smooth,
}

impl Chorus {
    pub fn new(rate: f64, ch: usize) -> Chorus {
        let max = (rate * 0.06) as usize;
        Chorus {
            rate,
            ch,
            lines: (0..ch).map(|_| DelayLine::new(max)).collect(),
            lfo: Lfo::default(),
            mix: Smooth::new(rate, 10.0),
            delay: Smooth::new(rate, 30.0),
            depth: Smooth::new(rate, 30.0),
        }
    }
}

impl Processor for Chorus {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let t = ctx.t;
        let hz = pf(e, "rate", t, 0.8).clamp(0.01, 20.0);
        let depth = (pf(e, "depth", t, 3.0).clamp(0.0, 10.0) * 0.001 * self.rate) as f32;
        let delay = (pf(e, "delay", t, 15.0).clamp(1.0, 45.0) * 0.001 * self.rate) as f32;
        let voices = (pf(e, "voices", t, 2.0).round() as usize).clamp(1, MAX_VOICES);
        let spread = (pf(e, "spread", t, 100.0) / 100.0).clamp(0.0, 1.0);
        let mix = (pf(e, "mix", t, 50.0) / 100.0).clamp(0.0, 1.0) as f32;
        let ch = chans(buf, self.ch);
        // Voices are mostly uncorrelated: scale for constant power, and blend dry and wet
        // with an equal-power crossfade so the mix knob doesn't change loudness.
        let inv_v = 1.0 / (voices as f32).sqrt();
        for i in 0..buf.frames {
            let m = self.mix.next(mix);
            let d0 = self.delay.next(delay);
            let dd = self.depth.next(depth);
            for c in 0..ch {
                let x = buf.ch(c)[i];
                let line = &mut self.lines[c];
                line.push(x);
                // Channels sit a quarter cycle apart at full spread.
                let ch_off = spread * 0.25 * c as f64;
                let mut wet = 0.0;
                for v in 0..voices {
                    let ph = ch_off + v as f64 / voices as f64;
                    let d = d0 + dd * 0.5 * (1.0 + self.lfo.sin_at(ph) as f32);
                    wet += line.read(d);
                }
                wet *= inv_v;
                let (gw, gd) = (m * std::f32::consts::FRAC_PI_2).sin_cos();
                buf.ch_mut(c)[i] = x * gd + wet * gw;
            }
            self.lfo.advance(hz, self.rate);
        }
    }
    fn reset(&mut self) {
        for l in self.lines.iter_mut() {
            l.clear();
        }
        self.mix.reset();
        self.delay.reset();
        self.depth.reset();
    }
}

pub struct Flanger {
    rate: f64,
    ch: usize,
    lines: Vec<DelayLine>,
    lfo: Lfo,
    mix: Smooth,
    fb: Smooth,
    delay: Smooth,
    depth: Smooth,
}

impl Flanger {
    pub fn new(rate: f64, ch: usize) -> Flanger {
        let max = (rate * 0.025) as usize;
        Flanger {
            rate,
            ch,
            lines: (0..ch).map(|_| DelayLine::new(max)).collect(),
            lfo: Lfo::default(),
            mix: Smooth::new(rate, 10.0),
            fb: Smooth::new(rate, 10.0),
            delay: Smooth::new(rate, 30.0),
            depth: Smooth::new(rate, 30.0),
        }
    }
}

impl Processor for Flanger {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let t = ctx.t;
        let hz = pf(e, "rate", t, 0.25).clamp(0.001, 20.0);
        let delay = (pf(e, "delay", t, 1.0).clamp(0.05, 10.0) * 0.001 * self.rate) as f32;
        let depth = (pf(e, "depth", t, 2.0).clamp(0.0, 10.0) * 0.001 * self.rate) as f32;
        let fb = (pf(e, "feedback", t, 50.0) / 100.0).clamp(-0.95, 0.95) as f32;
        let mix = (pf(e, "mix", t, 50.0) / 100.0).clamp(0.0, 1.0) as f32;
        let ch = chans(buf, self.ch);
        for i in 0..buf.frames {
            let m = self.mix.next(mix);
            let f = self.fb.next(fb);
            let d0 = self.delay.next(delay);
            let dd = self.depth.next(depth);
            // Triangle-ish sweep from a raised cosine, channels a quarter cycle apart.
            for c in 0..ch {
                let sweep = 0.5 - 0.5 * self.lfo.sin_at(0.25 + 0.25 * c as f64) as f32;
                let d = d0 + dd * sweep;
                let x = buf.ch(c)[i];
                let line = &mut self.lines[c];
                // Read before writing this sample (feedback needs it), so one less.
                let y = line.read(d - 1.0);
                // Clamp what goes back in so high feedback can ring but never run away.
                line.push((x + f * y).clamp(-8.0, 8.0));
                buf.ch_mut(c)[i] = x + (y - x) * m;
            }
            self.lfo.advance(hz, self.rate);
        }
    }
    fn reset(&mut self) {
        for l in self.lines.iter_mut() {
            l.clear();
        }
        self.mix.reset();
        self.fb.reset();
        self.delay.reset();
        self.depth.reset();
    }
}

const MAX_STAGES: usize = 12;

#[derive(Copy, Clone, Default)]
struct ApChain {
    x1: [f32; MAX_STAGES],
    y1: [f32; MAX_STAGES],
    last: f32,
}

pub struct Phaser {
    rate: f64,
    ch: usize,
    st: Vec<ApChain>,
    lfo: Lfo,
    coef: [f32; MAX_CHANNELS],
    mix: Smooth,
    fb: Smooth,
    tick: usize,
}

/// Allpass coefficient for a first-order section with -90 degrees at `fc`.
#[inline]
pub fn ap1_coef(fc: f64, rate: f64) -> f32 {
    let t = (std::f64::consts::PI * fc.clamp(10.0, rate * 0.45) / rate).tan();
    ((t - 1.0) / (t + 1.0)) as f32
}

impl Phaser {
    pub fn new(rate: f64, ch: usize) -> Phaser {
        Phaser {
            rate,
            ch,
            st: vec![ApChain::default(); ch],
            lfo: Lfo::default(),
            coef: [0.0; MAX_CHANNELS],
            mix: Smooth::new(rate, 10.0),
            fb: Smooth::new(rate, 10.0),
            tick: 0,
        }
    }
}

impl Processor for Phaser {
    fn process(&mut self, e: &EffectInstance, ctx: &Ctx, buf: &mut Planar) {
        let t = ctx.t;
        let hz = pf(e, "rate", t, 0.5).clamp(0.001, 20.0);
        let center = pf(e, "center", t, 1000.0).clamp(20.0, self.rate * 0.4);
        let depth = (pf(e, "depth", t, 70.0) / 100.0).clamp(0.0, 1.0);
        let stages = match ps(e, "stages", "4") {
            "6" => 6,
            "8" => 8,
            "12" => 12,
            _ => 4,
        };
        let fbk = (pf(e, "feedback", t, 30.0) / 100.0).clamp(-0.95, 0.95) as f32;
        let mix = (pf(e, "mix", t, 50.0) / 100.0).clamp(0.0, 1.0) as f32;
        let ch = chans(buf, self.ch);
        for i in 0..buf.frames {
            // Coefficients at control rate (every 16 samples): the sweep is slow.
            if self.tick == 0 {
                for c in 0..ch {
                    let sw = self.lfo.sin_at(0.25 * c as f64);
                    let fc = center * 2f64.powf(2.0 * depth * sw);
                    self.coef[c] = ap1_coef(fc, self.rate);
                }
            }
            self.tick = (self.tick + 1) & 15;
            let m = self.mix.next(mix);
            let f = self.fb.next(fbk);
            for c in 0..ch {
                let a = self.coef[c];
                let s = &mut self.st[c];
                let x = buf.ch(c)[i];
                let mut v = x + f * s.last;
                for k in 0..stages {
                    let y = a * v + s.x1[k] - a * s.y1[k];
                    s.x1[k] = v;
                    s.y1[k] = y;
                    v = y;
                }
                // Keep the loop finite and bounded no matter the input.
                s.last = v.clamp(-8.0, 8.0);
                buf.ch_mut(c)[i] = x + (v - x) * m;
            }
            self.lfo.advance(hz, self.rate);
        }
    }
    fn reset(&mut self) {
        for s in self.st.iter_mut() {
            *s = ApChain::default();
        }
        self.mix.reset();
        self.fb.reset();
        self.tick = 0;
    }
}

#[cfg(test)]
mod tests {
    use crate::util::testing::*;
    use razor_core::Value;

    /// Average power (dB) of the Welch spectrum around `f` (3 bins).
    fn band(spec: &[f64], f: f64, n: usize) -> f64 {
        let k = (f / (RATE / n as f64)).round() as usize;
        (spec[k - 1] + spec[k] + spec[k + 1]) / 3.0
    }

    #[test]
    fn static_flanger_notches_at_half_inverse_delay() {
        // No sweep, no feedback, 50% mix: y = (x + x[n - D]) / 2, notches at (2k + 1) / 2D.
        let mut e = inst("razor.audio.flanger");
        setf(&mut e, "depth", 0.0);
        setf(&mut e, "feedback", 0.0);
        setf(&mut e, "delay", 1.0);
        let x = noise(48000 * 4, 0.5, 11);
        let y = run_id(&e, &[x]);
        let n = 4096;
        let s = welch_db(&y[0][4800..], n);
        let notch = band(&s, 500.0, n);
        let peak = band(&s, 1000.0, n);
        assert!(peak - notch > 25.0, "notch {notch} peak {peak}");
        assert!(band(&s, 1500.0, n) < peak - 25.0);
    }

    #[test]
    fn flanger_feedback_stays_bounded() {
        let mut e = inst("razor.audio.flanger");
        setf(&mut e, "feedback", 95.0);
        let sq: Vec<f32> = (0..96000)
            .map(|i| if (i / 50) % 2 == 0 { 1.0 } else { -1.0 })
            .collect();
        let y = run_id(&e, &[sq]);
        assert!(y[0].iter().all(|v| v.is_finite() && v.abs() < 25.0));
    }

    #[test]
    fn static_phaser_notches_where_phase_is_180() {
        // Four stages at fc: each -45 degrees where tan(pi f / fs) = tan(pi fc / fs) tan(pi / 8).
        let fc = 1000.0;
        let mut e = inst("razor.audio.phaser");
        setf(&mut e, "depth", 0.0);
        setf(&mut e, "feedback", 0.0);
        setf(&mut e, "center", fc);
        set(&mut e, "stages", Value::Choice("4".into()));
        let w = (std::f64::consts::PI * fc / RATE).tan();
        let f_notch = (w * (std::f64::consts::PI / 8.0).tan()).atan() * RATE / std::f64::consts::PI;
        let y = run_id(&e, &[sine(f_notch, 0.5, 48000)]);
        assert!(
            tone_db(&y[0][24000..], f_notch) < -6.0 - 40.0,
            "notch at {f_notch}: {}",
            tone_db(&y[0][24000..], f_notch)
        );
        let y = run_id(&e, &[sine(fc, 0.5, 48000)]);
        // At fc the four stages give -360 degrees: in phase, full level.
        assert!((tone_db(&y[0][24000..], fc) + 6.02).abs() < 0.2);
    }

    #[test]
    fn chorus_keeps_pitch_center_and_level() {
        let e = inst("razor.audio.chorus");
        let x = sine(440.0, 0.5, 48000 * 2);
        let y = run_id(&e, &[x.clone(), x]);
        let pf = peak_freq(&y[0][48000..], 32768);
        assert!((pf - 440.0).abs() < 3.0, "peak {pf}");
        let lvl = rms_db(&y[0][48000..]) - rms_db(&sine(440.0, 0.5, 48000));
        assert!(lvl.abs() < 3.0, "level {lvl}");
        // Left and right differ (spread).
        assert!(y[0][60000..60100] != y[1][60000..60100]);
    }
}
