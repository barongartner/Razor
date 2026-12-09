//! Shared building blocks: parameter smoothing, LFOs, fractional delay lines, crossovers,
//! envelope followers, a fast noise source. Everything here allocates only in `new`.

pub use razor_audio::dsp::MAX_CHANNELS;
pub use razor_audio::dsp::{
    BiquadState, Coefs, FilterKind, Planar, db_to_gain, gain_to_db, pb, pf, ps, time_coef,
};
pub use razor_audio::effects::{Ctx, Processor};

use std::f64::consts::PI;

/// Channels a processor actually touches this block (never more than it was built for).
#[inline]
pub fn chans(buf: &Planar, built: usize) -> usize {
    buf.channels.min(built)
}

/// One-pole parameter smoother (about 10 ms), so knob moves and keyframe jumps don't zipper.
#[derive(Copy, Clone, Debug)]
pub struct Smooth {
    pub v: f32,
    coef: f32,
    fresh: bool,
}

impl Smooth {
    pub fn new(rate: f64, ms: f64) -> Smooth {
        Smooth {
            v: 0.0,
            coef: time_coef(ms, rate) as f32,
            fresh: true,
        }
    }
    #[inline]
    pub fn next(&mut self, target: f32) -> f32 {
        if self.fresh {
            self.v = target;
            self.fresh = false;
        }
        self.v = target + (self.v - target) * self.coef;
        self.v
    }
    /// True when the value has settled on `target` (a block can skip per-sample work).
    #[inline]
    pub fn settled(&self, target: f32) -> bool {
        !self.fresh && (self.v - target).abs() <= 1e-6 * target.abs().max(1e-3)
    }
    pub fn snap(&mut self, target: f32) {
        self.v = target;
        self.fresh = false;
    }
    pub fn reset(&mut self) {
        self.fresh = true;
    }
}

/// Sine LFO with phase in cycles.
#[derive(Copy, Clone, Debug, Default)]
pub struct Lfo {
    pub phase: f64,
}

impl Lfo {
    #[inline]
    pub fn advance(&mut self, hz: f64, rate: f64) {
        self.phase += hz / rate;
        if self.phase >= 1.0 {
            self.phase -= self.phase.floor();
        }
    }
    #[inline]
    pub fn sin_at(&self, offset: f64) -> f64 {
        ((self.phase + offset) * 2.0 * PI).sin()
    }
}

/// Power-of-two circular delay line with fractional (cubic Hermite) reads.
pub struct DelayLine {
    buf: Vec<f32>,
    mask: usize,
    pos: usize,
}

impl DelayLine {
    pub fn new(max_delay: usize) -> DelayLine {
        let n = (max_delay + 4).next_power_of_two();
        DelayLine {
            buf: vec![0.0; n],
            mask: n - 1,
            pos: 0,
        }
    }
    #[inline]
    pub fn push(&mut self, x: f32) {
        self.pos = (self.pos + 1) & self.mask;
        self.buf[self.pos] = x;
    }
    /// Sample written `d` pushes ago (0 is the newest).
    #[inline]
    pub fn tap(&self, d: usize) -> f32 {
        self.buf[(self.pos.wrapping_sub(d)) & self.mask]
    }
    /// Fractional delay in samples (>= 1 for a clean cubic read).
    #[inline]
    pub fn read(&self, delay: f32) -> f32 {
        let d = delay.max(1.0).min((self.mask - 3) as f32);
        let i = d as usize;
        let f = d - i as f32;
        let y0 = self.tap(i.wrapping_sub(1));
        let y1 = self.tap(i);
        let y2 = self.tap(i + 1);
        let y3 = self.tap(i + 2);
        let c1 = 0.5 * (y2 - y0);
        let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        ((c3 * f + c2) * f + c1) * f + y1
    }
    pub fn clear(&mut self) {
        self.buf.fill(0.0);
    }
    pub fn capacity(&self) -> usize {
        self.mask + 1
    }
}

/// Second-order allpass (RBJ), the phase match for a Linkwitz-Riley 4 crossover at the same
/// frequency.
pub fn allpass2(freq: f64, q: f64, rate: f64) -> Coefs {
    let f = freq.clamp(1.0, rate * 0.49);
    let w0 = 2.0 * PI * f / rate;
    let (sn, cs) = w0.sin_cos();
    let alpha = sn / (2.0 * q);
    let a0 = 1.0 + alpha;
    Coefs {
        b0: (1.0 - alpha) / a0,
        b1: -2.0 * cs / a0,
        b2: 1.0,
        a1: -2.0 * cs / a0,
        a2: (1.0 - alpha) / a0,
    }
}

/// Linkwitz-Riley 4th order split: low = two Butterworth lowpasses, high = two Butterworth
/// highpasses. low + high is an allpass, so the bands sum flat.
#[derive(Copy, Clone, Debug)]
pub struct Lr4Coefs {
    pub lp: Coefs,
    pub hp: Coefs,
    pub ap: Coefs,
    pub freq: f64,
}

impl Lr4Coefs {
    pub fn new(freq: f64, rate: f64) -> Lr4Coefs {
        let q = std::f64::consts::FRAC_1_SQRT_2;
        Lr4Coefs {
            lp: Coefs::new(FilterKind::LowPass, freq, q, 0.0, rate),
            hp: Coefs::new(FilterKind::HighPass, freq, q, 0.0, rate),
            ap: allpass2(freq, q, rate),
            freq,
        }
    }
}

#[derive(Copy, Clone, Debug, Default)]
pub struct Lr4State {
    lp: [BiquadState; 2],
    hp: [BiquadState; 2],
}

impl Lr4State {
    /// (low, high).
    #[inline]
    pub fn split(&mut self, c: &Lr4Coefs, x: f64) -> (f64, f64) {
        let lo = self.lp[0].tick(&c.lp, x);
        let lo = self.lp[1].tick(&c.lp, lo);
        let hi = self.hp[0].tick(&c.hp, x);
        let hi = self.hp[1].tick(&c.hp, hi);
        (lo, hi)
    }
    pub fn reset(&mut self) {
        *self = Lr4State::default();
    }
}

/// Peak envelope follower with separate attack and release (linear domain).
#[derive(Copy, Clone, Debug, Default)]
pub struct Follower {
    pub env: f32,
    att: f32,
    rel: f32,
}

impl Follower {
    pub fn new(attack_ms: f64, release_ms: f64, rate: f64) -> Follower {
        Follower {
            env: 0.0,
            att: time_coef(attack_ms, rate) as f32,
            rel: time_coef(release_ms, rate) as f32,
        }
    }
    pub fn set(&mut self, attack_ms: f64, release_ms: f64, rate: f64) {
        self.att = time_coef(attack_ms, rate) as f32;
        self.rel = time_coef(release_ms, rate) as f32;
    }
    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        let c = if x > self.env { self.att } else { self.rel };
        self.env = x + (self.env - x) * c;
        self.env
    }
}

/// Fast dB of a linear magnitude (floor at -160 dB). Uses log2 so it stays cheap per sample.
#[inline]
pub fn lin_to_db(x: f32) -> f32 {
    if x <= 1e-8 {
        -160.0
    } else {
        6.020_6 * x.log2()
    }
}

#[inline]
pub fn db_to_lin(db: f32) -> f32 {
    razor_audio::dsp::db_to_gain_f32(db)
}

/// Soft-knee compressor gain computer: dB of gain reduction (<= 0) for a detector level.
#[inline]
pub fn comp_gain_db(level_db: f32, threshold: f32, ratio: f32, knee: f32) -> f32 {
    let over = level_db - threshold;
    let slope = 1.0 - 1.0 / ratio.max(1.0);
    if knee > 0.0 && over.abs() <= knee * 0.5 {
        let x = over + knee * 0.5;
        -slope * x * x / (2.0 * knee)
    } else if over > 0.0 {
        -slope * over
    } else {
        0.0
    }
}

/// Small, fast, deterministic noise source.
#[derive(Copy, Clone, Debug)]
pub struct Rng(pub u32);

impl Rng {
    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }
    /// Uniform in [-1, 1).
    #[inline]
    pub fn uniform(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (2.0 / (1u32 << 24) as f32) - 1.0
    }
    /// Roughly Gaussian with unit variance (sum of four uniforms).
    #[inline]
    pub fn gauss(&mut self) -> f32 {
        (self.uniform() + self.uniform() + self.uniform() + self.uniform()) * 0.866_025_4
    }
}

/// One-pole lowpass (6 dB/oct).
#[derive(Copy, Clone, Debug, Default)]
pub struct OnePole {
    z: f32,
    a: f32,
}

impl OnePole {
    pub fn lowpass(freq: f64, rate: f64) -> OnePole {
        let mut p = OnePole::default();
        p.set(freq, rate);
        p
    }
    pub fn set(&mut self, freq: f64, rate: f64) {
        self.a = (1.0 - (-2.0 * PI * freq.clamp(1.0, rate * 0.49) / rate).exp()) as f32;
    }
    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        self.z += self.a * (x - self.z);
        self.z
    }
    pub fn reset(&mut self) {
        self.z = 0.0;
    }
}

/// DC blocker (about 10 Hz highpass).
#[derive(Copy, Clone, Debug, Default)]
pub struct DcBlock {
    x1: f32,
    y1: f32,
    r: f32,
}

impl DcBlock {
    pub fn new(rate: f64) -> DcBlock {
        DcBlock {
            x1: 0.0,
            y1: 0.0,
            r: (1.0 - 2.0 * PI * 10.0 / rate) as f32,
        }
    }
    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        let y = x - self.x1 + self.r * self.y1;
        self.x1 = x;
        self.y1 = y;
        y
    }
    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }
}

/// Parse a track id or similar unsigned number from text, ignoring spaces and a leading `#`.
pub fn parse_u64(s: &str) -> Option<u64> {
    let t = s.trim().trim_start_matches('#').trim();
    if t.is_empty() { None } else { t.parse().ok() }
}

#[cfg(test)]
pub mod testing {
    //! Signal generators and measurement for the unit tests.
    use super::*;
    use razor_core::{EffectId, EffectInstance, Time, Value};

    pub const RATE: f64 = 48000.0;

    pub fn inst(id: &str) -> EffectInstance {
        razor_core::registry::get(id)
            .unwrap_or_else(|| panic!("{id} not registered"))
            .instantiate(EffectId(1))
    }

    pub fn set(e: &mut EffectInstance, name: &str, v: Value) {
        e.params
            .get_mut(name)
            .unwrap_or_else(|| panic!("no param {name}"))
            .value = v;
    }

    pub fn setf(e: &mut EffectInstance, name: &str, v: f64) {
        set(e, name, Value::Float(v));
    }

    pub fn sine(freq: f64, amp: f64, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (amp * (2.0 * PI * freq * i as f64 / RATE).sin()) as f32)
            .collect()
    }

    pub fn noise(n: usize, amp: f32, seed: u32) -> Vec<f32> {
        let mut r = Rng(seed | 1);
        (0..n).map(|_| r.uniform() * amp).collect()
    }

    /// Run a processor over per-channel input in blocks; returns per-channel output.
    pub fn run(
        p: &mut dyn Processor,
        e: &EffectInstance,
        input: &[Vec<f32>],
        block: usize,
    ) -> Vec<Vec<f32>> {
        let ch = input.len();
        let n = input[0].len();
        let mut out = vec![vec![0.0f32; n]; ch];
        let mut buf = Planar::new(ch, block);
        let mut i = 0;
        while i < n {
            let m = block.min(n - i);
            buf.set_len(ch, m);
            for c in 0..ch {
                buf.ch_mut(c).copy_from_slice(&input[c][i..i + m]);
            }
            let ctx = Ctx {
                rate: RATE,
                t: Time::from_samples(i as i64, RATE as u32),
            };
            p.process(e, &ctx, &mut buf);
            for c in 0..ch {
                out[c][i..i + m].copy_from_slice(buf.ch(c));
            }
            i += m;
        }
        out
    }

    /// Build and run an effect by id (configure called) on mono-duplicated stereo.
    pub fn run_id(e: &EffectInstance, input: &[Vec<f32>]) -> Vec<Vec<f32>> {
        let mut p = crate::make(&e.kind, RATE, input.len(), 512).expect("make");
        p.configure(e);
        run(p.as_mut(), e, input, 512)
    }

    pub fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    pub fn rms_db(x: &[f32]) -> f64 {
        gain_to_db(rms(x))
    }

    /// Magnitude spectrum (Hann window) of the first power-of-two chunk of `x`; returns
    /// (bin width in Hz, magnitudes).
    pub fn spectrum(x: &[f32], n: usize) -> (f64, Vec<f64>) {
        use rustfft::{FftPlanner, num_complex::Complex};
        let mut buf: Vec<Complex<f64>> = (0..n)
            .map(|i| {
                let w = 0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos();
                Complex::new(x[i] as f64 * w, 0.0)
            })
            .collect();
        FftPlanner::new().plan_fft_forward(n).process(&mut buf);
        (
            RATE / n as f64,
            buf[..n / 2]
                .iter()
                .map(|c| c.norm() * 4.0 / n as f64)
                .collect(),
        )
    }

    /// Frequency of the strongest bin, refined by parabolic interpolation on log magnitudes.
    pub fn peak_freq(x: &[f32], n: usize) -> f64 {
        let (bw, m) = spectrum(x, n);
        let (k, _) = m
            .iter()
            .enumerate()
            .skip(2)
            .fold((0, 0.0), |a, (i, v)| if *v > a.1 { (i, *v) } else { a });
        let (a, b, c) = (m[k - 1].ln(), m[k].ln(), m[k + 1].ln());
        let d = 0.5 * (a - c) / (a - 2.0 * b + c);
        (k as f64 + d) * bw
    }

    /// Level in dB of a sine at `freq` in `x` (by correlation, exact for steady sines).
    pub fn tone_db(x: &[f32], freq: f64) -> f64 {
        let (mut s, mut c) = (0.0, 0.0);
        for (i, v) in x.iter().enumerate() {
            let ph = 2.0 * PI * freq * i as f64 / RATE;
            s += *v as f64 * ph.sin();
            c += *v as f64 * ph.cos();
        }
        let amp = 2.0 * (s * s + c * c).sqrt() / x.len() as f64;
        gain_to_db(amp)
    }

    /// Average power spectrum in dB (Welch, Hann, n-point frames, 50% overlap).
    pub fn welch_db(x: &[f32], n: usize) -> Vec<f64> {
        let mut acc = vec![0.0f64; n / 2];
        let mut frames = 0;
        let mut i = 0;
        while i + n <= x.len() {
            let (_, m) = spectrum(&x[i..], n);
            for (a, v) in acc.iter_mut().zip(m) {
                *a += v * v;
            }
            frames += 1;
            i += n / 2;
        }
        acc.iter()
            .map(|a| 10.0 * (a / frames as f64).max(1e-30).log10())
            .collect()
    }
}
