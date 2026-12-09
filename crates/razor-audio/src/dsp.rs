//! Small DSP building blocks: dB math, biquads (RBJ cookbook), parameter evaluation that never
//! allocates, and the planar buffer every processor works on.

use razor_core::{EffectInstance, Interp, Param, Time, Value};
use std::f64::consts::PI;

pub const MAX_CHANNELS: usize = 8;

#[inline]
pub fn db_to_gain(db: f64) -> f64 {
    if db <= -150.0 { 0.0 } else { 10f64.powf(db / 20.0) }
}

#[inline]
pub fn gain_to_db(g: f64) -> f64 {
    if g <= 1e-8 { -160.0 } else { 20.0 * g.log10() }
}

#[inline]
pub fn db_to_gain_f32(db: f32) -> f32 {
    if db <= -150.0 { 0.0 } else { (db * (std::f32::consts::LN_10 / 20.0)).exp() }
}

/// Anything quieter than this (-400 dB) is flushed to zero in feedback state.
pub const FLUSH: f32 = 1e-20;

/// Zero for values too small to hear, so decaying feedback state (reverb tanks, filter
/// memories, envelopes) reaches exact zero instead of crawling through the subnormal range,
/// where x86 floating point runs up to 100x slower.
#[inline]
pub fn flush(x: f32) -> f32 {
    if x.abs() < FLUSH { 0.0 } else { x }
}

/// One-pole smoothing coefficient for a time constant in milliseconds.
#[inline]
pub fn time_coef(ms: f64, rate: f64) -> f64 {
    if ms <= 0.0 { 0.0 } else { (-1.0 / (ms * 0.001 * rate)).exp() }
}

/// Evaluate a float parameter at item-local `t` without cloning `Value`s (no allocation).
pub fn eval_param_f(p: &Param, t: Time) -> f64 {
    let k = &p.keys;
    if k.is_empty() {
        return p.value.as_f64().unwrap_or(0.0);
    }
    if t <= k[0].t {
        return k[0].v.as_f64().unwrap_or(0.0);
    }
    let last = &k[k.len() - 1];
    if t >= last.t {
        return last.v.as_f64().unwrap_or(0.0);
    }
    let i = k.partition_point(|kf| kf.t <= t) - 1;
    let (a, b) = (&k[i], &k[i + 1]);
    let (va, vb) = (a.v.as_f64().unwrap_or(0.0), b.v.as_f64().unwrap_or(0.0));
    let span = (b.t - a.t).0.max(1) as f64;
    let frac = (t - a.t).0 as f64 / span;
    match a.interp {
        Interp::Hold => va,
        Interp::Linear => va + (vb - va) * frac,
        i => va + (vb - va) * i.ease(frac),
    }
}

/// Float parameter `name` of an effect at `t`, or `default` when it's missing.
pub fn pf(e: &EffectInstance, name: &str, t: Time, default: f64) -> f64 {
    match e.params.get(name) {
        Some(p) => eval_param_f(p, t),
        None => default,
    }
}

/// Bool parameter (not animated).
pub fn pb(e: &EffectInstance, name: &str, default: bool) -> bool {
    match e.params.get(name) {
        Some(p) => p.value.as_bool(),
        None => default,
    }
}

/// Choice/text parameter as a borrowed str (not animated).
pub fn ps<'a>(e: &'a EffectInstance, name: &str, default: &'a str) -> &'a str {
    match e.params.get(name).map(|p| &p.value) {
        Some(Value::Choice(s)) | Some(Value::Text(s)) => s.as_str(),
        _ => default,
    }
}

/// The next keyframe time strictly after `t` across every animated float param of `e`, so
/// sample-accurate processors can split a block exactly on keyframes.
pub fn next_key_after(p: &Param, t: Time) -> Option<Time> {
    let i = p.keys.partition_point(|k| k.t <= t);
    p.keys.get(i).map(|k| k.t)
}

/// Planar audio: channel `c` is `data[c * cap .. c * cap + frames]`.
pub struct Planar {
    data: Vec<f32>,
    cap: usize,
    pub channels: usize,
    pub frames: usize,
}

impl Planar {
    pub fn new(channels: usize, cap: usize) -> Planar {
        Planar { data: vec![0.0; channels.max(1) * cap], cap, channels, frames: 0 }
    }
    pub fn cap(&self) -> usize {
        self.cap
    }
    /// Change the channel count and frame count without reallocating when it fits.
    pub fn set_len(&mut self, channels: usize, frames: usize) {
        assert!(frames <= self.cap, "planar buffer overflow: {frames} > {}", self.cap);
        if channels * self.cap > self.data.len() {
            self.data.resize(channels * self.cap, 0.0);
        }
        self.channels = channels;
        self.frames = frames;
    }
    #[inline]
    pub fn ch(&self, c: usize) -> &[f32] {
        &self.data[c * self.cap..c * self.cap + self.frames]
    }
    #[inline]
    pub fn ch_mut(&mut self, c: usize) -> &mut [f32] {
        let (cap, n) = (self.cap, self.frames);
        &mut self.data[c * cap..c * cap + n]
    }
    /// Two different channels mutably at once.
    pub fn pair_mut(&mut self, a: usize, b: usize) -> (&mut [f32], &mut [f32]) {
        assert!(a < b);
        let (cap, n) = (self.cap, self.frames);
        let (lo, hi) = self.data.split_at_mut(b * cap);
        (&mut lo[a * cap..a * cap + n], &mut hi[..n])
    }
    pub fn clear(&mut self) {
        for c in 0..self.channels {
            self.ch_mut(c).fill(0.0);
        }
    }
    pub fn add_from(&mut self, o: &Planar, gain: f32) {
        for c in 0..self.channels.min(o.channels) {
            let src = o.ch(c);
            for (d, s) in self.ch_mut(c).iter_mut().zip(src) {
                *d += *s * gain;
            }
        }
    }
    pub fn copy_from(&mut self, o: &Planar) {
        self.set_len(o.channels, o.frames);
        for c in 0..o.channels {
            let (cap, n) = (self.cap, self.frames);
            self.data[c * cap..c * cap + n].copy_from_slice(o.ch(c));
        }
    }
    /// Fill from interleaved samples with `src_ch` channels, mapping to this buffer's channels
    /// (mono to all, stereo down to mono by averaging, extra channels dropped).
    pub fn load_interleaved(&mut self, src: &[f32], src_ch: usize) {
        let n = self.frames;
        let ch = self.channels;
        for c in 0..ch {
            let cap = self.cap;
            let dst = &mut self.data[c * cap..c * cap + n];
            if src_ch == ch || (src_ch > ch && ch > 1) {
                for (i, d) in dst.iter_mut().enumerate() {
                    *d = src[i * src_ch + c];
                }
            } else if src_ch == 1 {
                for (i, d) in dst.iter_mut().enumerate() {
                    *d = src[i];
                }
            } else if ch == 1 {
                let k = 1.0 / src_ch as f32;
                for (i, d) in dst.iter_mut().enumerate() {
                    let mut s = 0.0;
                    for j in 0..src_ch {
                        s += src[i * src_ch + j];
                    }
                    *d = s * k;
                }
            } else {
                // Fewer source channels than ours (but not mono): wrap.
                for (i, d) in dst.iter_mut().enumerate() {
                    *d = src[i * src_ch + (c % src_ch)];
                }
            }
        }
    }
    pub fn store_interleaved(&self, dst: &mut [f32]) {
        let ch = self.channels;
        if ch == 2 {
            let (l, r) = (self.ch(0), self.ch(1));
            for ((d, a), b) in dst[..2 * self.frames].chunks_exact_mut(2).zip(l).zip(r) {
                d[0] = *a;
                d[1] = *b;
            }
            return;
        }
        for c in 0..ch {
            for (i, s) in self.ch(c).iter().enumerate() {
                dst[i * ch + c] = *s;
            }
        }
    }
    pub fn peak(&self) -> f32 {
        let mut p = 0.0f32;
        for c in 0..self.channels {
            for s in self.ch(c) {
                p = p.max(s.abs());
            }
        }
        p
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum FilterKind {
    LowPass,
    HighPass,
    Bell,
    LowShelf,
    HighShelf,
    Notch,
    BandPass,
}

/// Biquad coefficients, normalized (a0 = 1).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Coefs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Coefs {
    pub const IDENTITY: Coefs = Coefs { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

    /// RBJ Audio EQ Cookbook.
    pub fn new(kind: FilterKind, freq: f64, q: f64, gain_db: f64, rate: f64) -> Coefs {
        let f = freq.clamp(1.0, rate * 0.49);
        let w0 = 2.0 * PI * f / rate;
        let (sn, cs) = w0.sin_cos();
        let q = q.max(0.01);
        let alpha = sn / (2.0 * q);
        let a = 10f64.powf(gain_db / 40.0);
        let (b0, b1, b2, a0, a1, a2) = match kind {
            FilterKind::LowPass => ((1.0 - cs) / 2.0, 1.0 - cs, (1.0 - cs) / 2.0, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
            FilterKind::HighPass => ((1.0 + cs) / 2.0, -(1.0 + cs), (1.0 + cs) / 2.0, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
            FilterKind::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
            FilterKind::Notch => (1.0, -2.0 * cs, 1.0, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
            FilterKind::Bell => (1.0 + alpha * a, -2.0 * cs, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cs, 1.0 - alpha / a),
            FilterKind::LowShelf => {
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cs + sq),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cs),
                    a * ((a + 1.0) - (a - 1.0) * cs - sq),
                    (a + 1.0) + (a - 1.0) * cs + sq,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cs),
                    (a + 1.0) + (a - 1.0) * cs - sq,
                )
            }
            FilterKind::HighShelf => {
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cs + sq),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cs),
                    a * ((a + 1.0) + (a - 1.0) * cs - sq),
                    (a + 1.0) - (a - 1.0) * cs + sq,
                    2.0 * ((a - 1.0) - (a + 1.0) * cs),
                    (a + 1.0) - (a - 1.0) * cs - sq,
                )
            }
        };
        Coefs { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    /// Magnitude response at `freq` (linear).
    pub fn magnitude(&self, freq: f64, rate: f64) -> f64 {
        let w = 2.0 * PI * freq / rate;
        let (c1, s1) = (w.cos(), w.sin());
        let (c2, s2) = ((2.0 * w).cos(), (2.0 * w).sin());
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        ((nr * nr + ni * ni) / (dr * dr + di * di)).sqrt()
    }
}

/// Transposed direct form II biquad, f64 state (stable at low frequencies).
#[derive(Copy, Clone, Debug, Default)]
pub struct BiquadState {
    z1: f64,
    z2: f64,
}

impl BiquadState {
    #[inline]
    pub fn tick(&mut self, c: &Coefs, x: f64) -> f64 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }
    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
    /// Zero a state that has decayed below hearing (call once per block after `tick`ing).
    #[inline]
    pub fn flush(&mut self) {
        if self.z1.abs() < FLUSH as f64 {
            self.z1 = 0.0;
        }
        if self.z2.abs() < FLUSH as f64 {
            self.z2 = 0.0;
        }
    }
    pub fn process(&mut self, c: &Coefs, buf: &mut [f32]) {
        for s in buf.iter_mut() {
            let y = self.tick(c, *s as f64);
            // Tiny f64 values would land in f32's subnormal range.
            *s = if y.abs() < FLUSH as f64 { 0.0 } else { y as f32 };
        }
        self.flush();
    }
}

/// Run the same biquad over two channels at once (two independent recursions interleave,
/// which keeps the FPU busy where one chain would wait on its own result).
pub fn process_pair(c: &Coefs, sa: &mut BiquadState, sb: &mut BiquadState, a: &mut [f32], b: &mut [f32]) {
    for (x, y) in a.iter_mut().zip(b.iter_mut()) {
        let ya = sa.tick(c, *x as f64);
        let yb = sb.tick(c, *y as f64);
        *x = if ya.abs() < FLUSH as f64 { 0.0 } else { ya as f32 };
        *y = if yb.abs() < FLUSH as f64 { 0.0 } else { yb as f32 };
    }
    sa.flush();
    sb.flush();
}

/// Butterworth Q values for cascades of 2nd order sections giving 12/24/48 dB per octave.
pub fn butterworth_qs(order: usize) -> &'static [f64] {
    match order {
        2 => &[std::f64::consts::FRAC_1_SQRT_2],
        4 => &[0.541_196_100_146_197, 1.306_562_964_876_376_7],
        _ => &[0.509_795_579_104_159_2, 0.601_344_886_935_045_1, 0.899_976_223_136_415_6, 2.562_915_447_741_505],
    }
}

/// Clamp NaN and infinities out of a buffer (a broken decoder must never blow up the mix),
/// and flush subnormals so they never reach the effects.
#[inline]
pub fn sanitize(buf: &mut [f32]) {
    for s in buf {
        if !s.is_finite() || s.abs() < FLUSH {
            *s = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn biquad_bell_gain_at_center() {
        let c = Coefs::new(FilterKind::Bell, 1000.0, 1.0, 6.0, 48000.0);
        assert!((gain_to_db(c.magnitude(1000.0, 48000.0)) - 6.0).abs() < 1e-6);
        let c = Coefs::new(FilterKind::HighPass, 100.0, std::f64::consts::FRAC_1_SQRT_2, 0.0, 48000.0);
        assert!((gain_to_db(c.magnitude(100.0, 48000.0)) + 3.0103).abs() < 0.01);
    }

    #[test]
    fn param_eval_matches_core() {
        let mut p = Param::new(Value::Float(0.0));
        p.set_key(Time::from_secs(0.0), Value::Float(-10.0), Interp::EaseInOut);
        p.set_key(Time::from_secs(1.0), Value::Float(10.0), Interp::Linear);
        for s in [0.0, 0.1, 0.33, 0.5, 0.9, 1.5] {
            let t = Time::from_secs(s);
            assert!((eval_param_f(&p, t) - p.eval(t).f()).abs() < 1e-9);
        }
    }
}
